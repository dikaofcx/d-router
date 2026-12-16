//! Bounded, transport-agnostic MCP JSON-RPC primitives.
//! This module deliberately has no I/O, process, network, credential, or provider API.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::fmt;

pub const JSONRPC_VERSION: &str = "2.0";
pub const MAX_MESSAGE_BYTES: usize = 1_048_576;
pub const MAX_BATCH_ITEMS: usize = 64;
pub const MAX_SSE_EVENT_BYTES: usize = 262_144;
pub const MAX_IDENTIFIER_LEN: usize = 128;
pub const MAX_DESCRIPTOR_COUNT: usize = 512;
pub const MAX_PAGE_TOKEN_LEN: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpError {
    InvalidRequest(String),
    InvalidParams(String),
    Parse(String),
    DuplicateId,
    DuplicateTool,
    UnknownMethod(String),
    InvalidState(String),
    LimitExceeded(&'static str),
    InvalidDescriptor(String),
    InvalidPageToken,
    NonMonotonicCursor,
}

impl fmt::Display for McpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRequest(s)
            | Self::InvalidParams(s)
            | Self::Parse(s)
            | Self::InvalidState(s)
            | Self::InvalidDescriptor(s)
            | Self::UnknownMethod(s) => f.write_str(s),
            Self::DuplicateId => f.write_str("duplicate JSON-RPC id"),
            Self::DuplicateTool => f.write_str("duplicate tool name"),
            Self::LimitExceeded(s) => write!(f, "limit exceeded: {s}"),
            Self::InvalidPageToken => f.write_str("invalid page token"),
            Self::NonMonotonicCursor => f.write_str("cursor is not monotonic"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RequestId {
    String(String),
    Number(serde_json::Number),
    Null,
}

impl RequestId {
    pub fn validate(&self) -> Result<(), McpError> {
        match self {
            Self::String(s) if s.is_empty() || s.len() > MAX_IDENTIFIER_LEN => {
                Err(McpError::InvalidRequest("id string out of bounds".into()))
            }
            Self::Number(n) if n.as_f64().is_none() => {
                Err(McpError::InvalidRequest("invalid numeric id".into()))
            }
            _ => Ok(()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub jsonrpc: String,
    pub id: RequestId,
    pub method: String,
    #[serde(default)]
    pub params: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Notification {
    pub jsonrpc: String,
    pub method: String,
    #[serde(default)]
    pub params: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub jsonrpc: String,
    pub id: RequestId,
    #[serde(flatten)]
    pub result_or_error: ResponseBody,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ResponseBody {
    Result { result: Value },
    Error { error: RpcError },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i32,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl RpcError {
    pub fn normalized(code: i32, message: impl Into<String>, data: Option<Value>) -> Self {
        Self {
            code,
            message: message.into(),
            data,
        }
    }
    pub fn for_request(err: &McpError) -> Self {
        match err {
            McpError::Parse(_) | McpError::InvalidRequest(_) => {
                Self::normalized(-32600, "Invalid Request", None)
            }
            McpError::InvalidParams(_) => Self::normalized(-32602, "Invalid params", None),
            McpError::UnknownMethod(_) => Self::normalized(-32601, "Method not found", None),
            _ => Self::normalized(-32600, "Invalid Request", None),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Envelope {
    Request(Request),
    Notification(Notification),
    Response(Response),
}

fn valid_method(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_IDENTIFIER_LEN && !s.chars().any(|c| c.is_control())
}

fn parse_object(v: Value) -> Result<Map<String, Value>, McpError> {
    v.as_object()
        .cloned()
        .ok_or_else(|| McpError::InvalidRequest("JSON-RPC message must be an object".into()))
}

fn parse_id(v: &Value) -> Result<RequestId, McpError> {
    if v.is_boolean() || v.is_array() || v.is_object() {
        return Err(McpError::InvalidRequest(
            "id must be string, number, or null".into(),
        ));
    }
    let id: RequestId = serde_json::from_value(v.clone())
        .map_err(|_| McpError::InvalidRequest("invalid id".into()))?;
    id.validate()?;
    Ok(id)
}

pub fn parse_message(bytes: &[u8]) -> Result<Envelope, McpError> {
    if bytes.len() > MAX_MESSAGE_BYTES {
        return Err(McpError::LimitExceeded("message bytes"));
    }
    let v: Value = serde_json::from_slice(bytes).map_err(|e| McpError::Parse(e.to_string()))?;
    let o = parse_object(v)?;
    if o.get("jsonrpc").and_then(Value::as_str) != Some(JSONRPC_VERSION) {
        return Err(McpError::InvalidRequest("jsonrpc must be \"2.0\"".into()));
    }
    let method = o.get("method").and_then(Value::as_str);
    let has_id = o.contains_key("id");
    if let Some(m) = method {
        if !valid_method(m) {
            return Err(McpError::InvalidRequest("invalid method".into()));
        }
        let params = o.get("params").cloned();
        if params
            .as_ref()
            .is_some_and(|value| !value.is_object() && !value.is_array())
        {
            return Err(McpError::InvalidRequest(
                "params must be an object or array".into(),
            ));
        }
        if has_id {
            let id_value = o
                .get("id")
                .ok_or_else(|| McpError::InvalidRequest("missing id".into()))?;
            let id = parse_id(id_value)?;
            Ok(Envelope::Request(Request {
                jsonrpc: JSONRPC_VERSION.into(),
                id,
                method: m.into(),
                params: params.clone(),
            }))
        } else {
            Ok(Envelope::Notification(Notification {
                jsonrpc: JSONRPC_VERSION.into(),
                method: m.into(),
                params,
            }))
        }
    } else {
        if !has_id
            || (!o.contains_key("result") && !o.contains_key("error"))
            || (o.contains_key("result") && o.contains_key("error"))
        {
            return Err(McpError::InvalidRequest("invalid response envelope".into()));
        }
        let id_value = o
            .get("id")
            .ok_or_else(|| McpError::InvalidRequest("missing id".into()))?;
        let id = parse_id(id_value)?;
        let body = if o.contains_key("result") {
            ResponseBody::Result {
                result: o.get("result").cloned().unwrap_or(Value::Null),
            }
        } else {
            ResponseBody::Error {
                error: serde_json::from_value(o.get("error").cloned().unwrap_or(Value::Null))
                    .map_err(|_| McpError::InvalidRequest("invalid error object".into()))?,
            }
        };
        Ok(Envelope::Response(Response {
            jsonrpc: JSONRPC_VERSION.into(),
            id,
            result_or_error: body,
        }))
    }
}

pub fn parse_batch(bytes: &[u8]) -> Result<Vec<Envelope>, McpError> {
    if bytes.len() > MAX_MESSAGE_BYTES {
        return Err(McpError::LimitExceeded("message bytes"));
    }
    let values: Vec<Value> =
        serde_json::from_slice(bytes).map_err(|e| McpError::Parse(e.to_string()))?;
    if values.is_empty() || values.len() > MAX_BATCH_ITEMS {
        return Err(McpError::LimitExceeded("batch items"));
    }
    let mut ids = HashSet::new();
    let mut out = Vec::with_capacity(values.len());
    for value in values {
        let envelope = parse_message(
            &serde_json::to_vec(&value).map_err(|e| McpError::Parse(e.to_string()))?,
        )?;
        if let Envelope::Request(r) = &envelope
            && !ids.insert(r.id.clone())
        {
            return Err(McpError::DuplicateId);
        }
        out.push(envelope);
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lifecycle {
    PreInit,
    PostInit {
        protocol_version: String,
        session: Option<String>,
    },
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capabilities {
    pub tools: bool,
    pub resources: bool,
    pub prompts: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LifecycleState {
    pub state: Lifecycle,
    pub capabilities: Capabilities,
}

impl Default for LifecycleState {
    fn default() -> Self {
        Self::new()
    }
}

impl LifecycleState {
    pub fn new() -> Self {
        Self {
            state: Lifecycle::PreInit,
            capabilities: Capabilities {
                tools: false,
                resources: false,
                prompts: false,
            },
        }
    }
    pub fn initialize(
        &mut self,
        protocol_version: &str,
        capabilities: Capabilities,
        session: Option<String>,
    ) -> Result<(), McpError> {
        if !matches!(self.state, Lifecycle::PreInit) {
            return Err(McpError::InvalidState(
                "initialize requires pre-init".into(),
            ));
        }
        if protocol_version.is_empty() || protocol_version.len() > MAX_IDENTIFIER_LEN {
            return Err(McpError::InvalidParams("invalid protocolVersion".into()));
        }
        if session
            .as_ref()
            .is_some_and(|s| s.is_empty() || s.len() > MAX_IDENTIFIER_LEN)
        {
            return Err(McpError::InvalidParams("invalid session".into()));
        }
        self.state = Lifecycle::PostInit {
            protocol_version: protocol_version.into(),
            session,
        };
        self.capabilities = capabilities;
        Ok(())
    }
    pub fn close(&mut self) {
        self.state = Lifecycle::Closed;
    }
    pub fn require_initialized(&self) -> Result<(), McpError> {
        if matches!(self.state, Lifecycle::PostInit { .. }) {
            Ok(())
        } else {
            Err(McpError::InvalidState("server is not initialized".into()))
        }
    }
}

fn safe_key(k: &str) -> bool {
    let k = k.to_ascii_lowercase();
    ![
        "command",
        "executable",
        "shell",
        "child_process",
        "stdio",
        "network",
        "credentials",
        "provider_api",
        "private_api",
    ]
    .iter()
    .any(|x| k == *x || k.contains(x))
}
fn safe_value(v: &Value) -> bool {
    match v {
        Value::Object(o) => o.iter().all(|(k, v)| safe_key(k) && safe_value(v)),
        Value::Array(a) => a.iter().all(safe_value),
        Value::String(s) => !["child_process", "private_api", "provider_api"]
            .iter()
            .any(|x| s.to_ascii_lowercase().contains(x)),
        _ => true,
    }
}
fn identifier(s: &str) -> Result<(), McpError> {
    if s.is_empty() || s.len() > MAX_IDENTIFIER_LEN || s.chars().any(|c| c.is_control()) {
        Err(McpError::InvalidDescriptor("invalid identifier".into()))
    } else {
        Ok(())
    }
}
fn schema_object(v: &Value) -> Result<(), McpError> {
    if !v.is_object() || !safe_value(v) {
        Err(McpError::InvalidDescriptor(
            "schema must be a safe object".into(),
        ))
    } else {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDescriptor {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub input_schema: Value,
}
impl ToolDescriptor {
    pub fn validate(&self) -> Result<(), McpError> {
        identifier(&self.name)?;
        schema_object(&self.input_schema)?;
        Ok(())
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceDescriptor {
    pub uri: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
}
impl ResourceDescriptor {
    pub fn validate(&self) -> Result<(), McpError> {
        identifier(&self.uri)?;
        if let Some(n) = &self.name {
            identifier(n)?;
        }
        Ok(())
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PromptDescriptor {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub arguments: Vec<String>,
}
impl PromptDescriptor {
    pub fn validate(&self) -> Result<(), McpError> {
        identifier(&self.name)?;
        if self.arguments.len() > MAX_DESCRIPTOR_COUNT {
            return Err(McpError::LimitExceeded("prompt arguments"));
        }
        for a in &self.arguments {
            identifier(a)?;
        }
        Ok(())
    }
}

#[derive(Debug, Default)]
pub struct ToolRegistry {
    tools: HashMap<String, ToolDescriptor>,
}
impl ToolRegistry {
    pub fn register(&mut self, tool: ToolDescriptor) -> Result<(), McpError> {
        tool.validate()?;
        if self.tools.len() >= MAX_DESCRIPTOR_COUNT {
            return Err(McpError::LimitExceeded("tools"));
        }
        if self.tools.contains_key(&tool.name) {
            return Err(McpError::DuplicateTool);
        }
        self.tools.insert(tool.name.clone(), tool);
        Ok(())
    }
    pub fn validate_call(&self, name: &str, arguments: &Value) -> Result<(), McpError> {
        identifier(name)?;
        let tool = self
            .tools
            .get(name)
            .ok_or_else(|| McpError::InvalidParams("unknown tool".into()))?;
        if !arguments.is_object() || !safe_value(arguments) {
            return Err(McpError::InvalidParams(
                "tool arguments must be a safe object".into(),
            ));
        }
        let validator = crate::json_schema::compile_schema(&tool.input_schema)
            .map_err(|message| McpError::InvalidDescriptor(message.into()))?;
        if validator.is_valid(arguments) {
            Ok(())
        } else {
            Err(McpError::InvalidParams(
                "tool arguments do not match the input schema".into(),
            ))
        }
    }
    pub fn len(&self) -> usize {
        self.tools.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }
}

pub fn validate_page_token(token: &str) -> Result<u64, McpError> {
    if token.is_empty()
        || token.len() > MAX_PAGE_TOKEN_LEN
        || !token.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(McpError::InvalidPageToken);
    }
    token.parse::<u64>().map_err(|_| McpError::InvalidPageToken)
}
pub fn next_page_token(previous: Option<&str>, cursor: u64) -> Result<String, McpError> {
    if let Some(p) = previous
        && cursor <= validate_page_token(p)?
    {
        return Err(McpError::NonMonotonicCursor);
    }
    Ok(cursor.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    pub event: Option<String>,
    pub id: Option<String>,
    pub data: String,
}
pub fn parse_sse_event(frame: &[u8]) -> Result<SseEvent, McpError> {
    if frame.len() > MAX_SSE_EVENT_BYTES {
        return Err(McpError::LimitExceeded("SSE event bytes"));
    }
    let text =
        std::str::from_utf8(frame).map_err(|_| McpError::Parse("SSE must be UTF-8".into()))?;
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut event = None;
    let mut id = None;
    let mut data = Vec::new();
    for line in normalized.split('\n') {
        if line.is_empty() {
            continue;
        }
        let (field, value) = line
            .split_once(':')
            .map_or((line, ""), |(a, b)| (a, b.strip_prefix(' ').unwrap_or(b)));
        match field {
            "event" => {
                if value.len() > MAX_IDENTIFIER_LEN {
                    return Err(McpError::LimitExceeded("SSE event name"));
                }
                event = Some(value.into());
            }
            "id" => {
                if value.len() > MAX_IDENTIFIER_LEN {
                    return Err(McpError::LimitExceeded("SSE id"));
                }
                id = Some(value.into());
            }
            "data" => data.push(value),
            _ => {}
        }
    }
    let data = data.join("\n");
    if data.len() > MAX_MESSAGE_BYTES {
        return Err(McpError::LimitExceeded("SSE data"));
    }
    Ok(SseEvent { event, id, data })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn tool(name: &str, schema: Value) -> ToolDescriptor {
        ToolDescriptor {
            name: name.into(),
            description: None,
            input_schema: schema,
        }
    }
    #[test]
    fn request_and_notification_parse() {
        assert!(matches!(
            parse_message(br#"{"jsonrpc":"2.0","id":1,"method":"x"}"#),
            Ok(Envelope::Request(_))
        ));
        assert!(matches!(
            parse_message(br#"{"jsonrpc":"2.0","method":"x"}"#),
            Ok(Envelope::Notification(_))
        ));
    }
    #[test]
    fn rejects_bad_version() {
        assert!(parse_message(br#"{"jsonrpc":"1.0","id":1,"method":"x"}"#).is_err());
    }
    #[test]
    fn rejects_invalid_id_type() {
        assert!(parse_message(br#"{"jsonrpc":"2.0","id":true,"method":"x"}"#).is_err());
    }
    #[test]
    fn rejects_empty_method() {
        assert!(parse_message(br#"{"jsonrpc":"2.0","id":1,"method":""}"#).is_err());
    }
    #[test]
    fn params_must_be_object_or_array() {
        assert!(
            parse_message(br#"{"jsonrpc":"2.0","id":1,"method":"ping","params":"oops"}"#).is_err()
        );
        assert!(
            parse_message(br#"{"jsonrpc":"2.0","id":1,"method":"ping","params":null}"#).is_err()
        );
        assert!(parse_message(br#"{"jsonrpc":"2.0","id":1,"method":"ping","params":[]}"#).is_ok());
    }
    #[test]
    fn response_correlation_shape() {
        let e = parse_message(br#"{"jsonrpc":"2.0","id":"a","result":{}}"#).unwrap();
        assert!(matches!(
            e,
            Envelope::Response(Response {
                id: RequestId::String(_),
                ..
            })
        ));
    }
    #[test]
    fn oversized_message() {
        let b = vec![b' '; MAX_MESSAGE_BYTES + 1];
        assert!(matches!(parse_message(&b), Err(McpError::LimitExceeded(_))));
    }
    #[test]
    fn bounded_batch_and_duplicate_ids() {
        let b = br#"[{"jsonrpc":"2.0","id":1,"method":"a"},{"jsonrpc":"2.0","id":1,"method":"b"}]"#;
        assert_eq!(parse_batch(b), Err(McpError::DuplicateId));
    }
    #[test]
    fn oversized_batch() {
        let b = format!(
            "[{}]",
            vec![r#"{"jsonrpc":"2.0","method":"x"}"#; MAX_BATCH_ITEMS + 1].join(",")
        );
        assert!(matches!(
            parse_batch(b.as_bytes()),
            Err(McpError::LimitExceeded(_))
        ));
    }
    #[test]
    fn lifecycle_transitions() {
        let mut s = LifecycleState::new();
        assert!(s.require_initialized().is_err());
        s.initialize(
            "2025-06-18",
            Capabilities {
                tools: true,
                resources: false,
                prompts: false,
            },
            Some("s".into()),
        )
        .unwrap();
        assert!(s.require_initialized().is_ok());
        assert!(
            s.initialize(
                "x",
                Capabilities {
                    tools: false,
                    resources: false,
                    prompts: false
                },
                None
            )
            .is_err()
        );
        s.close();
        assert!(s.require_initialized().is_err());
    }
    #[test]
    fn invalid_session() {
        let mut s = LifecycleState::new();
        assert!(
            s.initialize(
                "x",
                Capabilities {
                    tools: false,
                    resources: false,
                    prompts: false
                },
                Some("".into())
            )
            .is_err()
        );
    }
    #[test]
    fn descriptor_validation() {
        assert!(
            tool("ok", serde_json::json!({"type":"object"}))
                .validate()
                .is_ok()
        );
        assert!(tool("", serde_json::json!({})).validate().is_err());
    }
    #[test]
    fn dangerous_tool_descriptor() {
        assert!(
            tool("bad", serde_json::json!({"command":"rm -rf /"}))
                .validate()
                .is_err()
        );
        assert!(
            tool("bad", serde_json::json!({"x":"private_api"}))
                .validate()
                .is_err()
        );
    }
    #[test]
    fn safe_resource_and_prompt_bounds() {
        assert!(
            ResourceDescriptor {
                uri: "u".into(),
                name: None,
                description: None
            }
            .validate()
            .is_ok()
        );
        let p = PromptDescriptor {
            name: "p".into(),
            description: None,
            arguments: vec!["a".into()],
        };
        assert!(p.validate().is_ok());
    }
    #[test]
    fn duplicate_tools() {
        let mut r = ToolRegistry::default();
        r.register(tool("x", serde_json::json!({}))).unwrap();
        assert_eq!(
            r.register(tool("x", serde_json::json!({}))),
            Err(McpError::DuplicateTool)
        );
    }
    #[test]
    fn tool_call_validation() {
        let mut r = ToolRegistry::default();
        r.register(tool(
            "x",
            serde_json::json!({
                "type":"object",
                "properties":{"query":{"type":"string"}},
                "required":["query"],
                "additionalProperties":false
            }),
        ))
        .unwrap();
        assert!(
            r.validate_call("x", &serde_json::json!({"query":"hello"}))
                .is_ok()
        );
        assert!(r.validate_call("x", &serde_json::json!({})).is_err());
        assert!(
            r.validate_call("x", &serde_json::json!({"query":42}))
                .is_err()
        );
        assert!(
            r.validate_call("x", &serde_json::json!({"query":"hello","other":true}))
                .is_err()
        );
        assert!(r.validate_call("no", &serde_json::json!({})).is_err());
        assert!(r.validate_call("x", &serde_json::json!([])).is_err());
    }
    #[test]
    fn dangerous_tool_arguments() {
        let mut r = ToolRegistry::default();
        r.register(tool("x", serde_json::json!({}))).unwrap();
        assert!(
            r.validate_call("x", &serde_json::json!({"shell":"bash"}))
                .is_err()
        );
    }
    #[test]
    fn error_normalization() {
        assert_eq!(
            RpcError::for_request(&McpError::UnknownMethod("x".into())).code,
            -32601
        );
        assert_eq!(
            RpcError::for_request(&McpError::InvalidParams("x".into())).code,
            -32602
        );
    }
    #[test]
    fn sse_multiline_data() {
        let e = parse_sse_event(b"event: message\nid: 7\ndata: one\ndata: two\n\n").unwrap();
        assert_eq!(e.data, "one\ntwo");
    }
    #[test]
    fn sse_delimiter_and_unknown_fields() {
        let e = parse_sse_event(b"data: a\r\ndata: b\nretry: 5\n\n").unwrap();
        assert_eq!(e.data, "a\nb");
    }
    #[test]
    fn sse_truncation() {
        let b = vec![b'x'; MAX_SSE_EVENT_BYTES + 1];
        assert!(matches!(
            parse_sse_event(&b),
            Err(McpError::LimitExceeded(_))
        ));
    }
    #[test]
    fn paging_validation_and_monotonicity() {
        assert_eq!(validate_page_token("12").unwrap(), 12);
        assert!(validate_page_token("x").is_err());
        assert_eq!(next_page_token(Some("2"), 3).unwrap(), "3");
        assert_eq!(
            next_page_token(Some("3"), 3),
            Err(McpError::NonMonotonicCursor)
        );
    }
    #[test]
    fn notification_has_no_id() {
        let e =
            parse_message(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).unwrap();
        assert!(matches!(e, Envelope::Notification(_)));
    }
    #[test]
    fn malformed_response_rejected() {
        assert!(parse_message(br#"{"jsonrpc":"2.0","id":1,"result":null,"error":{}}"#).is_err());
    }
}
