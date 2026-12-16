use crate::translate::MAX_RESPONSES_REASONING_BYTES;
use bytes::{Bytes, BytesMut};
use futures_util::{Stream, StreamExt, stream};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    future::Future,
    io,
    pin::Pin,
};

#[derive(Clone, Debug)]
pub enum StreamMode {
    AnthropicToOpenAi { model: String, include_usage: bool },
    OpenAiToLegacy { model: String },
    OpenAiToResponses { model: String },
    OpenAiToAnthropic { model: String },
    AnthropicPassthrough { model: String },
}

pub fn relay<S, E>(
    upstream: S,
    mode: StreamMode,
) -> impl Stream<Item = Result<Bytes, io::Error>> + Send
where
    S: Stream<Item = Result<Bytes, E>> + Send + 'static,
    E: std::error::Error + Send + Sync + 'static,
{
    let state = RelayState {
        upstream: Box::pin(upstream),
        translator: SseTranslator::new(mode),
        ended: false,
    };
    stream::unfold(state, |mut state| async move {
        loop {
            if let Some(output) = state.translator.outputs.pop_front() {
                return Some((Ok(Bytes::from(output)), state));
            }
            if state.ended {
                return None;
            }
            match state.upstream.next().await {
                Some(Ok(chunk)) => state.translator.push(&chunk),
                Some(Err(error)) => {
                    state.ended = true;
                    return Some((Err(io::Error::other(error)), state));
                }
                None => {
                    state.translator.finish();
                    state.ended = true;
                }
            }
        }
    })
}

const MAX_OLLAMA_NDJSON_LINE_BYTES: usize = 1024 * 1024;

struct OllamaRelayState<S, F> {
    upstream: Pin<Box<S>>,
    translator: OllamaNdjsonTranslator,
    on_terminal: Option<F>,
    ended: bool,
}

/// Incrementally translate Ollama's native `/api/chat` NDJSON stream into OpenAI Chat SSE.
/// Invalid records are surfaced as stream errors and are never forwarded as assistant text.
#[cfg(test)]
pub fn relay_ollama<S, F, Fut>(
    upstream: S,
    model: String,
    on_terminal: F,
) -> impl Stream<Item = Result<Bytes, io::Error>> + Send
where
    S: Stream<Item = Result<Bytes, reqwest::Error>> + Send + 'static,
    F: FnOnce(Result<TokenUsage, String>) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    relay_ollama_with_tool_limit(
        upstream,
        model,
        crate::ollama_tools::MAX_TOOL_CALLS,
        on_terminal,
    )
}

pub fn relay_ollama_with_tool_limit<S, F, Fut>(
    upstream: S,
    model: String,
    max_tool_calls: usize,
    on_terminal: F,
) -> impl Stream<Item = Result<Bytes, io::Error>> + Send
where
    S: Stream<Item = Result<Bytes, reqwest::Error>> + Send + 'static,
    F: FnOnce(Result<TokenUsage, String>) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let state = OllamaRelayState {
        upstream: Box::pin(upstream),
        translator: OllamaNdjsonTranslator::new(model, max_tool_calls),
        on_terminal: Some(on_terminal),
        ended: false,
    };
    stream::unfold(state, |mut state| async move {
        loop {
            if let Some(output) = state.translator.outputs.pop_front() {
                return Some((Ok(Bytes::from(output)), state));
            }
            if state.ended {
                return None;
            }
            match state.upstream.next().await {
                Some(Ok(chunk)) => {
                    if let Err(message) = state.translator.push(&chunk) {
                        state.ended = true;
                        run_ollama_terminal_callback(&mut state, Err(message.to_owned())).await;
                        return Some((Err(io::Error::other(message)), state));
                    }
                    if state.translator.done {
                        state.ended = true;
                        let usage = state.translator.usage;
                        run_ollama_terminal_callback(&mut state, Ok(usage)).await;
                    }
                }
                Some(Err(error)) => {
                    state.ended = true;
                    let message = error.to_string();
                    run_ollama_terminal_callback(&mut state, Err(message.clone())).await;
                    return Some((Err(io::Error::other(message)), state));
                }
                None => {
                    if let Err(message) = state.translator.finish() {
                        state.ended = true;
                        run_ollama_terminal_callback(&mut state, Err(message.to_owned())).await;
                        return Some((Err(io::Error::other(message)), state));
                    }
                    if !state.translator.done {
                        state.ended = true;
                        let message = "Ollama NDJSON stream ended before a done=true record";
                        run_ollama_terminal_callback(&mut state, Err(message.to_owned())).await;
                        return Some((Err(io::Error::other(message)), state));
                    }
                    state.ended = true;
                    let usage = state.translator.usage;
                    run_ollama_terminal_callback(&mut state, Ok(usage)).await;
                }
            }
        }
    })
}

async fn run_ollama_terminal_callback<S, F, Fut>(
    state: &mut OllamaRelayState<S, F>,
    result: Result<TokenUsage, String>,
) where
    F: FnOnce(Result<TokenUsage, String>) -> Fut,
    Fut: Future<Output = ()>,
{
    if let Some(callback) = state.on_terminal.take() {
        callback(result).await;
    }
}

struct OllamaNdjsonTranslator {
    buffer: BytesMut,
    outputs: VecDeque<String>,
    id: String,
    created: u64,
    model: String,
    usage: TokenUsage,
    max_tool_calls: usize,
    tool_calls: BTreeMap<u64, String>,
    tool_call_ids: BTreeSet<String>,
    started: bool,
    done: bool,
}

impl OllamaNdjsonTranslator {
    fn new(model: String, max_tool_calls: usize) -> Self {
        Self {
            buffer: BytesMut::new(),
            outputs: VecDeque::new(),
            id: format!("chatcmpl-{}", uuid::Uuid::new_v4().simple()),
            created: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_secs())
                .unwrap_or_default(),
            model,
            usage: TokenUsage::default(),
            max_tool_calls,
            tool_calls: BTreeMap::new(),
            tool_call_ids: BTreeSet::new(),
            started: false,
            done: false,
        }
    }

    fn push(&mut self, chunk: &[u8]) -> Result<(), &'static str> {
        if self.done {
            return Ok(());
        }
        let mut remaining = chunk;
        while !remaining.is_empty() {
            if let Some(newline) = remaining.iter().position(|byte| *byte == b'\n') {
                if self.buffer.len().saturating_add(newline) > MAX_OLLAMA_NDJSON_LINE_BYTES {
                    return Err("Ollama NDJSON record exceeded the 1 MiB line limit");
                }
                self.buffer.extend_from_slice(&remaining[..newline]);
                let line = std::mem::take(&mut self.buffer);
                remaining = &remaining[newline + 1..];
                self.process_line(&line)?;
                if self.done {
                    return Ok(());
                }
            } else {
                if self.buffer.len().saturating_add(remaining.len()) > MAX_OLLAMA_NDJSON_LINE_BYTES
                {
                    return Err("Ollama NDJSON record exceeded the 1 MiB line limit");
                }
                self.buffer.extend_from_slice(remaining);
                break;
            }
        }
        Ok(())
    }

    fn finish(&mut self) -> Result<(), &'static str> {
        if self.done || self.buffer.is_empty() {
            return Ok(());
        }
        let line = std::mem::take(&mut self.buffer);
        self.process_line(&line)
    }

    fn process_line(&mut self, line: &[u8]) -> Result<(), &'static str> {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.iter().all(|byte| byte.is_ascii_whitespace()) {
            return Ok(());
        }
        let value: Value = serde_json::from_slice(line)
            .map_err(|_| "Ollama stream contains a malformed or non-JSON record")?;
        if !value.is_object() {
            return Err("Ollama stream record must be a JSON object");
        }
        for (field, item) in value.as_object().unwrap() {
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
            ) && !item.is_null()
            {
                return Err("Ollama stream record contains an unsupported field");
            }
        }
        if value.get("error").is_some() {
            return Err("Ollama stream returned an application-level error");
        }
        let done = value
            .get("done")
            .and_then(Value::as_bool)
            .ok_or("Ollama stream record is missing a boolean done field")?;
        if done {
            let mut finish_reason = crate::ollama::openai_finish_reason(value.get("done_reason"))?;
            let prompt_tokens = crate::ollama::ollama_reported_count(&value, "prompt_eval_count")?;
            let cached_prompt_tokens =
                crate::ollama::ollama_reported_count(&value, "prompt_eval_cached_count")?;
            let completion_tokens = crate::ollama::ollama_reported_count(&value, "eval_count")?;
            crate::ollama::validate_cached_prompt_tokens(prompt_tokens, cached_prompt_tokens)?;
            if let Some(message) = value.get("message") {
                let message = message
                    .as_object()
                    .ok_or("Ollama terminal stream message must be an object")?;
                self.push_message(message)?;
            }
            if finish_reason == "tool_calls" && self.tool_calls.is_empty() {
                return Err("Ollama reported tool_calls without returning any tool calls");
            }
            if !self.tool_calls.is_empty() {
                finish_reason = "tool_calls";
            }
            self.usage = TokenUsage {
                input_tokens: prompt_tokens.unwrap_or_default(),
                output_tokens: completion_tokens.unwrap_or_default(),
                input_tokens_reported: prompt_tokens.is_some(),
                output_tokens_reported: completion_tokens.is_some(),
                cached_input_tokens: cached_prompt_tokens,
                ..TokenUsage::default()
            };
            if !self.started {
                self.push_chunk(json!({"role":"assistant"}));
                self.started = true;
            }
            self.push_terminal_chunk(finish_reason);
            self.outputs.push_back("data: [DONE]\n\n".to_owned());
            self.done = true;
            return Ok(());
        }

        let message = value
            .get("message")
            .and_then(Value::as_object)
            .ok_or("Ollama stream record is missing its message object")?;
        self.push_message(message)
    }

    fn push_message(
        &mut self,
        message: &serde_json::Map<String, Value>,
    ) -> Result<(), &'static str> {
        let content = crate::ollama::ollama_assistant_text(message)?;
        let tool_calls = crate::ollama_tools::assistant_tool_calls(message)?;
        if !self.started {
            self.push_chunk(json!({"role":"assistant"}));
            self.started = true;
        }
        let mut delta = serde_json::Map::new();
        if !content.is_empty() {
            delta.insert("content".to_owned(), json!(content));
        }
        let mut new_tool_calls = Vec::new();
        for tool_call in tool_calls {
            let index = tool_call
                .get("index")
                .and_then(Value::as_u64)
                .ok_or("Ollama tool call index is invalid")?;
            let id = tool_call
                .get("id")
                .and_then(Value::as_str)
                .ok_or("Ollama tool call ID is invalid")?;
            let name = tool_call
                .pointer("/function/name")
                .and_then(Value::as_str)
                .ok_or("Ollama tool call name is invalid")?;
            let arguments = tool_call
                .pointer("/function/arguments")
                .and_then(Value::as_str)
                .ok_or("Ollama tool call arguments are invalid")?;
            let signature = format!("{id}\u{1f}{name}\u{1f}{arguments}");
            if let Some(existing) = self.tool_calls.get(&index) {
                if existing != &signature {
                    return Err("Ollama stream emitted conflicting calls for a tool index");
                }
                continue;
            }
            if self.tool_calls.len() >= self.max_tool_calls {
                return Err("Ollama returned more tool calls than the request permits");
            }
            if index >= self.max_tool_calls as u64 {
                return Err("Ollama tool call index is outside the request limit");
            }
            if !self.tool_call_ids.insert(id.to_owned()) {
                return Err("Ollama returned a duplicate tool call ID");
            }
            self.tool_calls.insert(index, signature);
            new_tool_calls.push(tool_call);
        }
        if !new_tool_calls.is_empty() {
            delta.insert("tool_calls".to_owned(), Value::Array(new_tool_calls));
        }
        if !delta.is_empty() {
            self.push_chunk(Value::Object(delta));
        }
        Ok(())
    }

    fn push_chunk(&mut self, delta: Value) {
        let value = json!({
            "id": self.id,
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": self.model,
            "choices": [{"index":0,"delta":delta,"finish_reason":null}]
        });
        self.outputs.push_back(format!("data: {value}\n\n"));
    }

    fn push_terminal_chunk(&mut self, finish_reason: &str) {
        let mut value = json!({
            "id": self.id,
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": self.model,
            "choices": [{"index":0,"delta":{},"finish_reason":finish_reason}]
        });
        if let Some(usage) = crate::ollama::openai_usage_from_ollama(
            self.usage
                .input_tokens_reported
                .then_some(self.usage.input_tokens),
            self.usage
                .output_tokens_reported
                .then_some(self.usage.output_tokens),
            self.usage.cached_input_tokens,
        ) {
            value["usage"] = usage;
        }
        self.outputs.push_back(format!("data: {value}\n\n"));
    }
}

pub fn relay_legacy<S>(
    upstream: S,
    model: String,
) -> impl Stream<Item = Result<Bytes, io::Error>> + Send
where
    S: Stream<Item = Result<Bytes, io::Error>> + Send + 'static,
{
    let state = RelayState {
        upstream: Box::pin(upstream),
        translator: SseTranslator::new(StreamMode::OpenAiToLegacy { model }),
        ended: false,
    };
    stream::unfold(state, |mut state| async move {
        loop {
            if let Some(output) = state.translator.outputs.pop_front() {
                return Some((Ok(Bytes::from(output)), state));
            }
            if state.ended {
                return None;
            }
            match state.upstream.next().await {
                Some(Ok(chunk)) => state.translator.push(&chunk),
                Some(Err(error)) => {
                    state.ended = true;
                    return Some((Err(error), state));
                }
                None => {
                    state.translator.finish();
                    state.ended = true;
                }
            }
        }
    })
}

pub fn relay_responses<S>(
    upstream: S,
    model: String,
) -> impl Stream<Item = Result<Bytes, io::Error>> + Send
where
    S: Stream<Item = Result<Bytes, io::Error>> + Send + 'static,
{
    relay_responses_inner(upstream, model)
}

pub fn relay_responses_bounded<S>(
    upstream: S,
    model: String,
    max_input_bytes: usize,
) -> impl Stream<Item = Result<Bytes, io::Error>> + Send
where
    S: Stream<Item = Result<Bytes, io::Error>> + Send + 'static,
{
    let limited = upstream.scan((0usize, false), move |(total, stopped), item| {
        if *stopped {
            return std::future::ready(None);
        }
        let result = match item {
            Ok(chunk) if chunk.len() <= max_input_bytes.saturating_sub(*total) => {
                *total = total.saturating_add(chunk.len());
                Some(Ok(chunk))
            }
            Ok(_) => {
                *stopped = true;
                Some(Err(io::Error::other(
                    "Responses stream exceeded the JSON aggregation input limit",
                )))
            }
            Err(error) => {
                *stopped = true;
                Some(Err(error))
            }
        };
        std::future::ready(result)
    });
    relay_responses_inner(limited, model)
}

fn relay_responses_inner<S>(
    upstream: S,
    model: String,
) -> impl Stream<Item = Result<Bytes, io::Error>> + Send
where
    S: Stream<Item = Result<Bytes, io::Error>> + Send + 'static,
{
    let state = RelayState {
        upstream: Box::pin(upstream),
        translator: SseTranslator::new(StreamMode::OpenAiToResponses { model }),
        ended: false,
    };
    stream::unfold(state, |mut state| async move {
        loop {
            if let Some(output) = state.translator.outputs.pop_front() {
                return Some((Ok(Bytes::from(output)), state));
            }
            if state.ended {
                return None;
            }
            match state.upstream.next().await {
                Some(Ok(chunk)) => state.translator.push(&chunk),
                Some(Err(error)) => {
                    state.ended = true;
                    return Some((Err(error), state));
                }
                None => {
                    state.translator.finish();
                    state.ended = true;
                }
            }
        }
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TokenUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub input_tokens_reported: bool,
    pub output_tokens_reported: bool,
    pub cached_input_tokens: Option<u64>,
    pub cache_creation_input_tokens: Option<u64>,
    pub reasoning_output_tokens: Option<u64>,
}

pub fn track_usage<S, F, Fut>(
    upstream: S,
    on_usage: F,
) -> impl Stream<Item = Result<Bytes, reqwest::Error>> + Send
where
    S: Stream<Item = Result<Bytes, reqwest::Error>> + Send + 'static,
    F: FnOnce(TokenUsage) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let state = UsageRelayState {
        upstream: Box::pin(upstream),
        parser: UsageParser::default(),
        on_usage: Some(Box::new(move |usage| Box::pin(on_usage(usage)))),
        ended: false,
    };
    stream::unfold(state, |mut state| async move {
        if state.ended {
            return None;
        }
        match state.upstream.next().await {
            Some(Ok(chunk)) => {
                state.parser.push(&chunk);
                Some((Ok(chunk), state))
            }
            Some(Err(error)) => {
                finish_usage(&mut state.parser, &mut state.on_usage).await;
                state.ended = true;
                Some((Err(error), state))
            }
            None => {
                finish_usage(&mut state.parser, &mut state.on_usage).await;
                None
            }
        }
    })
}

type UsageCallback = Box<dyn FnOnce(TokenUsage) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send>;

struct UsageRelayState<S> {
    upstream: Pin<Box<S>>,
    parser: UsageParser,
    on_usage: Option<UsageCallback>,
    ended: bool,
}

async fn finish_usage(parser: &mut UsageParser, callback: &mut Option<UsageCallback>) {
    parser.finish();
    if let Some((usage, callback)) = take_usage(parser, callback) {
        callback(usage).await;
    }
}

fn take_usage(
    parser: &mut UsageParser,
    callback: &mut Option<UsageCallback>,
) -> Option<(TokenUsage, UsageCallback)> {
    parser.finish();
    parser.usage().zip(callback.take())
}

impl<S> Drop for UsageRelayState<S> {
    fn drop(&mut self) {
        let Some((usage, callback)) = take_usage(&mut self.parser, &mut self.on_usage) else {
            return;
        };
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        handle.spawn(callback(usage));
    }
}

#[derive(Default)]
struct UsageParser {
    input: Vec<u8>,
    usage: TokenUsage,
    has_input: bool,
    has_output: bool,
}

impl UsageParser {
    fn push(&mut self, bytes: &[u8]) {
        self.input.extend_from_slice(bytes);
        while let Some((position, length)) = find_frame_end(&self.input) {
            let frame = self.input.drain(..position).collect::<Vec<_>>();
            self.input.drain(..length);
            self.process_frame(&frame);
        }
    }

    fn finish(&mut self) {
        if !self.input.is_empty() {
            let frame = std::mem::take(&mut self.input);
            self.process_frame(&frame);
        }
    }

    fn usage(&self) -> Option<TokenUsage> {
        (self.has_input
            || self.has_output
            || self.usage.cached_input_tokens.is_some()
            || self.usage.cache_creation_input_tokens.is_some()
            || self.usage.reasoning_output_tokens.is_some())
        .then_some(self.usage)
    }

    fn process_frame(&mut self, raw: &[u8]) {
        let Some(frame) = parse_frame(raw) else {
            return;
        };
        let Ok(value) = serde_json::from_str::<Value>(&frame.data) else {
            return;
        };
        self.observe(crate::native_usage::parse_reported_usage(&value));
    }

    fn observe(&mut self, reported: crate::native_usage::ReportedUsage) {
        if let Some(input_tokens) = reported.input_tokens {
            self.usage.input_tokens = input_tokens;
            self.usage.input_tokens_reported = true;
            self.has_input = true;
        }
        if let Some(output_tokens) = reported.output_tokens {
            self.usage.output_tokens = output_tokens;
            self.usage.output_tokens_reported = true;
            self.has_output = true;
        }
        if reported.cached_input_tokens.is_some() {
            self.usage.cached_input_tokens = reported.cached_input_tokens;
        }
        if reported.cache_creation_input_tokens.is_some() {
            self.usage.cache_creation_input_tokens = reported.cache_creation_input_tokens;
        }
        if reported.reasoning_output_tokens.is_some() {
            self.usage.reasoning_output_tokens = reported.reasoning_output_tokens;
        }
    }
}

struct RelayState<S> {
    upstream: Pin<Box<S>>,
    translator: SseTranslator,
    ended: bool,
}

struct SseTranslator {
    mode: Translator,
    input: Vec<u8>,
    outputs: VecDeque<Vec<u8>>,
}

enum Translator {
    AnthropicToOpenAi(AnthropicToOpenAi),
    OpenAiToLegacy(OpenAiToLegacy),
    OpenAiToResponses(OpenAiToResponses),
    OpenAiToAnthropic(OpenAiToAnthropic),
    AnthropicPassthrough { model: String },
}

impl SseTranslator {
    fn new(mode: StreamMode) -> Self {
        let mode = match mode {
            StreamMode::AnthropicToOpenAi {
                model,
                include_usage,
            } => Translator::AnthropicToOpenAi(AnthropicToOpenAi::new(model, include_usage)),
            StreamMode::OpenAiToLegacy { model } => {
                Translator::OpenAiToLegacy(OpenAiToLegacy::new(model))
            }
            StreamMode::OpenAiToResponses { model } => {
                Translator::OpenAiToResponses(OpenAiToResponses::new(model))
            }
            StreamMode::OpenAiToAnthropic { model } => {
                Translator::OpenAiToAnthropic(OpenAiToAnthropic::new(model))
            }
            StreamMode::AnthropicPassthrough { model } => {
                Translator::AnthropicPassthrough { model }
            }
        };
        Self {
            mode,
            input: Vec::new(),
            outputs: VecDeque::new(),
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        self.input.extend_from_slice(bytes);
        while let Some((position, length)) = find_frame_end(&self.input) {
            let frame = self.input.drain(..position).collect::<Vec<_>>();
            self.input.drain(..length);
            self.process_frame(&frame);
        }
    }

    fn finish(&mut self) {
        if !self.input.is_empty() {
            let frame = std::mem::take(&mut self.input);
            self.process_frame(&frame);
        }
        let output = match &mut self.mode {
            Translator::AnthropicToOpenAi(translator) => translator.finish(),
            Translator::OpenAiToLegacy(translator) => translator.finish(),
            Translator::OpenAiToResponses(translator) => translator.finish(),
            Translator::OpenAiToAnthropic(translator) => translator.finish(),
            Translator::AnthropicPassthrough { .. } => Vec::new(),
        };
        self.outputs
            .extend(output.into_iter().map(String::into_bytes));
    }

    fn process_frame(&mut self, raw: &[u8]) {
        let Some(frame) = parse_frame(raw) else {
            return;
        };
        let output = match &mut self.mode {
            Translator::AnthropicToOpenAi(translator) => translator.process(&frame),
            Translator::OpenAiToLegacy(translator) => translator.process(&frame),
            Translator::OpenAiToResponses(translator) => translator.process(&frame),
            Translator::OpenAiToAnthropic(translator) => translator.process(&frame),
            Translator::AnthropicPassthrough { model } => {
                if frame.data.trim() == "[DONE]" {
                    vec!["data: [DONE]\n\n".to_owned()]
                } else if let Ok(mut value) = serde_json::from_str::<Value>(&frame.data) {
                    let event = frame
                        .event
                        .clone()
                        .or_else(|| value.get("type").and_then(Value::as_str).map(str::to_owned))
                        .unwrap_or_else(|| "message".to_owned());
                    if event == "message_start" {
                        value["message"]["model"] = json!(model);
                    }
                    vec![format_anthropic(&event, &value)]
                } else {
                    vec![format!("data: {}\n\n", frame.data)]
                }
            }
        };
        self.outputs
            .extend(output.into_iter().map(String::into_bytes));
    }
}

fn find_frame_end(input: &[u8]) -> Option<(usize, usize)> {
    let lf = input
        .windows(2)
        .position(|window| window == b"\n\n")
        .map(|p| (p, 2));
    let crlf = input
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|p| (p, 4));
    match (lf, crlf) {
        (Some(a), Some(b)) => Some(if a.0 <= b.0 { a } else { b }),
        (Some(found), None) | (None, Some(found)) => Some(found),
        (None, None) => None,
    }
}

struct SseFrame {
    event: Option<String>,
    data: String,
}

fn parse_frame(raw: &[u8]) -> Option<SseFrame> {
    let text = String::from_utf8_lossy(raw);
    let mut event = None;
    let mut data = Vec::new();
    for line in text.lines() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.starts_with(':') {
            continue;
        }
        if let Some(value) = line.strip_prefix("event:") {
            event = Some(value.strip_prefix(' ').unwrap_or(value).to_owned());
        } else if let Some(value) = line.strip_prefix("data:") {
            data.push(value.strip_prefix(' ').unwrap_or(value).to_owned());
        }
    }
    if data.is_empty() {
        None
    } else {
        Some(SseFrame {
            event,
            data: data.join("\n"),
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SseContentSignal {
    #[default]
    Empty,
    Content,
    Opaque,
}

#[derive(Default)]
pub struct SseContentDetector {
    pending: Vec<u8>,
    signal: SseContentSignal,
    saw_input: bool,
    saw_frame: bool,
}

impl SseContentDetector {
    pub fn push(&mut self, bytes: &[u8]) -> SseContentSignal {
        if self.signal != SseContentSignal::Empty {
            return self.signal;
        }
        self.saw_input |= !bytes.is_empty();
        self.pending.extend_from_slice(bytes);
        while let Some((position, delimiter_len)) = find_frame_end(&self.pending) {
            self.saw_frame = true;
            self.signal = classify_sse_frame(&self.pending[..position]);
            if self.signal != SseContentSignal::Empty {
                return self.signal;
            }
            self.pending.drain(..position + delimiter_len);
        }
        self.signal
    }

    pub fn finish(&mut self) -> SseContentSignal {
        if self.signal != SseContentSignal::Empty {
            return self.signal;
        }
        if !self.pending.is_empty() {
            self.signal = classify_sse_frame(&self.pending);
        } else if self.saw_input && !self.saw_frame {
            self.signal = SseContentSignal::Opaque;
        }
        self.signal
    }
}

fn classify_sse_frame(raw: &[u8]) -> SseContentSignal {
    let text = String::from_utf8_lossy(raw);
    let Some(frame) = parse_frame(raw) else {
        let recognized_control_only = text.lines().all(|line| {
            let line = line.strip_suffix('\r').unwrap_or(line);
            line.is_empty()
                || line.starts_with(':')
                || line.starts_with("event:")
                || line.starts_with("id:")
                || line.starts_with("retry:")
        });
        return if recognized_control_only {
            SseContentSignal::Empty
        } else {
            SseContentSignal::Opaque
        };
    };
    if frame.data.trim() == "[DONE]" {
        return SseContentSignal::Empty;
    }
    let Ok(value) = serde_json::from_str::<Value>(&frame.data) else {
        return SseContentSignal::Opaque;
    };
    if let Some(choices) = value.get("choices").and_then(Value::as_array) {
        if choices.is_empty() {
            return if value.get("usage").is_some() {
                SseContentSignal::Opaque
            } else {
                SseContentSignal::Empty
            };
        }
        for choice in choices {
            if let Some(delta) = choice.get("delta") {
                let Some(fields) = delta.as_object() else {
                    return SseContentSignal::Opaque;
                };
                for (key, field) in fields {
                    if key == "role" || field.is_null() {
                        continue;
                    }
                    match key.as_str() {
                        "content" | "refusal" | "reasoning" | "reasoning_content" => {
                            if field.as_str().is_some_and(|text| !text.is_empty())
                                || field.is_array() && !field.as_array().unwrap().is_empty()
                            {
                                return SseContentSignal::Content;
                            }
                        }
                        "tool_calls" | "function_call" | "audio" | "annotations" => {
                            if !field.as_object().is_some_and(serde_json::Map::is_empty)
                                && !field.as_array().is_some_and(Vec::is_empty)
                            {
                                return SseContentSignal::Content;
                            }
                        }
                        _ => return SseContentSignal::Opaque,
                    }
                }
            } else if choice.get("message").is_some_and(|message| {
                message.get("content").is_some_and(|content| {
                    content.as_str().is_some_and(|text| !text.is_empty())
                        || content.as_array().is_some_and(|items| !items.is_empty())
                }) || message
                    .get("tool_calls")
                    .is_some_and(|calls| calls.as_array().is_some_and(|items| !items.is_empty()))
            }) {
                return SseContentSignal::Content;
            } else if choice.get("delta").is_none()
                && choice.get("finish_reason").is_none_or(Value::is_null)
            {
                return SseContentSignal::Opaque;
            }
        }
        return SseContentSignal::Empty;
    }

    match event_name(&frame, &value).as_str() {
        "ping" | "content_block_stop" | "message_stop" => SseContentSignal::Empty,
        "message_start" | "message_delta" => {
            if value.get("usage").is_some() || value.pointer("/message/usage").is_some() {
                SseContentSignal::Opaque
            } else {
                SseContentSignal::Empty
            }
        }
        "content_block_start" => {
            let block = value.get("content_block").unwrap_or(&Value::Null);
            match block.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if block
                        .get("text")
                        .and_then(Value::as_str)
                        .is_some_and(|text| !text.is_empty())
                    {
                        SseContentSignal::Content
                    } else {
                        SseContentSignal::Empty
                    }
                }
                Some("tool_use") => SseContentSignal::Content,
                Some(_) => SseContentSignal::Content,
                None => SseContentSignal::Opaque,
            }
        }
        "content_block_delta" => {
            let delta = value.get("delta").unwrap_or(&Value::Null);
            let delta_type = delta.get("type").and_then(Value::as_str);
            let text = match delta_type {
                Some("text_delta") => delta.get("text").and_then(Value::as_str),
                Some("input_json_delta") => delta.get("partial_json").and_then(Value::as_str),
                Some("thinking_delta") => delta.get("thinking").and_then(Value::as_str),
                Some("signature_delta") => delta.get("signature").and_then(Value::as_str),
                _ => return SseContentSignal::Opaque,
            };
            if text.is_some_and(|text| !text.is_empty()) {
                SseContentSignal::Content
            } else {
                SseContentSignal::Empty
            }
        }
        "error" => SseContentSignal::Opaque,
        _ => SseContentSignal::Opaque,
    }
}

fn event_name(frame: &SseFrame, value: &Value) -> String {
    frame
        .event
        .clone()
        .or_else(|| value.get("type").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_default()
}
pub const MAX_CHAT_JSON_STREAM_BYTES: usize = 16 * 1024 * 1024;

#[derive(Default)]
struct ChatJsonToolCall {
    id: String,
    name: String,
    arguments: String,
}

#[derive(Default)]
struct ChatJsonChoice {
    content: String,
    reasoning: String,
    finish_reason: Option<String>,
    tool_calls: BTreeMap<u64, ChatJsonToolCall>,
}

pub fn chat_completion_json_from_sse(
    input: &[u8],
    fallback_model: &str,
) -> Result<Value, &'static str> {
    if input.len() > MAX_CHAT_JSON_STREAM_BYTES {
        return Err("Chat stream exceeded the JSON aggregation limit");
    }

    let mut remaining = input;
    let mut saw_json_chunk = false;
    let mut response_id = None;
    let mut created = None;
    let mut model = None;
    let mut usage = None;
    let mut choices = BTreeMap::<u64, ChatJsonChoice>::new();

    while let Some((position, delimiter_len)) = find_frame_end(remaining) {
        process_chat_json_frame(
            &remaining[..position],
            &mut saw_json_chunk,
            &mut response_id,
            &mut created,
            &mut model,
            &mut usage,
            &mut choices,
        )?;
        remaining = &remaining[position + delimiter_len..];
    }
    if !remaining.is_empty() {
        process_chat_json_frame(
            remaining,
            &mut saw_json_chunk,
            &mut response_id,
            &mut created,
            &mut model,
            &mut usage,
            &mut choices,
        )?;
    }
    if !saw_json_chunk {
        return Err("Chat stream ended without a JSON response chunk");
    }

    if choices.is_empty() {
        choices.insert(0, ChatJsonChoice::default());
    }
    let output_choices = choices
        .into_iter()
        .map(|(choice_index, choice)| {
            let has_tool_calls = !choice.tool_calls.is_empty();
            let mut message = json!({
                "role": "assistant",
                "content": if choice.content.is_empty() && has_tool_calls {
                    Value::Null
                } else {
                    json!(choice.content)
                }
            });
            if !choice.reasoning.is_empty() {
                message["reasoning_content"] = json!(choice.reasoning);
            }
            if has_tool_calls {
                message["tool_calls"] = Value::Array(
                    choice
                        .tool_calls
                        .into_iter()
                        .map(|(tool_index, tool)| {
                            let id = if tool.id.is_empty() {
                                format!("call_{choice_index}_{tool_index}")
                            } else {
                                tool.id
                            };
                            json!({
                                "id": id,
                                "type": "function",
                                "function": {
                                    "name": tool.name,
                                    "arguments": tool.arguments
                                }
                            })
                        })
                        .collect(),
                );
            }
            json!({
                "index": choice_index,
                "message": message,
                "finish_reason": choice.finish_reason.unwrap_or_else(|| "stop".to_owned())
            })
        })
        .collect::<Vec<_>>();

    let mut response = json!({
        "id": response_id.unwrap_or_else(|| format!("chatcmpl-{}", uuid::Uuid::new_v4())),
        "object": "chat.completion",
        "created": created.unwrap_or_else(|| json!(chrono::Utc::now().timestamp())),
        "model": model.unwrap_or_else(|| fallback_model.to_owned()),
        "choices": output_choices
    });
    if let Some(usage) = usage {
        response["usage"] = usage;
    }
    Ok(response)
}

fn process_chat_json_frame(
    raw: &[u8],
    saw_json_chunk: &mut bool,
    response_id: &mut Option<String>,
    created: &mut Option<Value>,
    model: &mut Option<String>,
    usage: &mut Option<Value>,
    choices: &mut BTreeMap<u64, ChatJsonChoice>,
) -> Result<(), &'static str> {
    let Some(frame) = parse_frame(raw) else {
        return Ok(());
    };
    if frame.data.trim() == "[DONE]" {
        return Ok(());
    }
    let value: Value =
        serde_json::from_str(&frame.data).map_err(|_| "Chat stream contained malformed JSON")?;
    if !value.is_object() {
        return Err("Chat stream contained a non-object JSON chunk");
    }
    if frame.event.as_deref() == Some("error")
        || value.get("error").is_some_and(|error| !error.is_null())
    {
        return Err("Provider returned an error event in the Chat stream");
    }
    *saw_json_chunk = true;
    if response_id.is_none() {
        *response_id = value.get("id").and_then(Value::as_str).map(str::to_owned);
    }
    if created.is_none() {
        *created = value
            .get("created")
            .filter(|value| !value.is_null())
            .cloned();
    }
    if model.is_none() {
        *model = value
            .get("model")
            .and_then(Value::as_str)
            .map(str::to_owned);
    }
    if value.get("usage").is_some_and(Value::is_object) {
        *usage = value.get("usage").cloned();
    }
    if let Some(raw_choices) = value.get("choices") {
        let raw_choices = raw_choices
            .as_array()
            .ok_or("Chat stream contained malformed choices")?;
        for raw_choice in raw_choices {
            let choice_index = raw_choice.get("index").and_then(Value::as_u64).unwrap_or(0);
            let choice = choices.entry(choice_index).or_default();
            if let Some(reason) = raw_choice.get("finish_reason").and_then(Value::as_str) {
                choice.finish_reason = Some(reason.to_owned());
            }
            let Some(delta) = raw_choice.get("delta").and_then(Value::as_object) else {
                continue;
            };
            if let Some(text) = delta.get("content").and_then(Value::as_str) {
                choice.content.push_str(text);
            } else if let Some(parts) = delta.get("content").and_then(Value::as_array) {
                for part in parts {
                    if part.get("type").and_then(Value::as_str) == Some("text")
                        && let Some(text) = part.get("text").and_then(Value::as_str)
                    {
                        choice.content.push_str(text);
                    } else if part.get("type").and_then(Value::as_str) == Some("thinking")
                        && let Some(text) = part
                            .get("thinking")
                            .and_then(Value::as_str)
                            .or_else(|| part.get("text").and_then(Value::as_str))
                    {
                        choice.reasoning.push_str(text);
                    }
                }
            }
            if let Some(text) = delta
                .get("reasoning_content")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
            {
                choice.reasoning.push_str(text);
            } else if let Some(text) = delta
                .get("reasoning")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
            {
                choice.reasoning.push_str(text);
            } else if let Some(details) = delta.get("reasoning_details").and_then(Value::as_array) {
                for detail in details {
                    if let Some(text) = detail
                        .as_str()
                        .or_else(|| detail.get("text").and_then(Value::as_str))
                        .or_else(|| detail.get("content").and_then(Value::as_str))
                    {
                        choice.reasoning.push_str(text);
                    }
                }
            }
            if let Some(tool_calls) = delta.get("tool_calls").and_then(Value::as_array) {
                for raw_tool in tool_calls {
                    let tool_index = raw_tool.get("index").and_then(Value::as_u64).unwrap_or(0);
                    let tool = choice.tool_calls.entry(tool_index).or_default();
                    if let Some(id) = raw_tool.get("id").and_then(Value::as_str) {
                        tool.id = id.to_owned();
                    }
                    if let Some(function) = raw_tool.get("function") {
                        if let Some(name) = function.get("name").and_then(Value::as_str) {
                            tool.name.push_str(name);
                        }
                        if let Some(arguments) = function.get("arguments") {
                            if let Some(arguments) = arguments.as_str() {
                                tool.arguments.push_str(arguments);
                            } else if let Ok(arguments) = serde_json::to_string(arguments) {
                                tool.arguments.push_str(&arguments);
                            }
                        }
                    }
                }
            }
            if let Some(function) = delta.get("function_call") {
                let tool = choice.tool_calls.entry(0).or_default();
                if let Some(name) = function.get("name").and_then(Value::as_str) {
                    tool.name.push_str(name);
                }
                if let Some(arguments) = function.get("arguments") {
                    if let Some(arguments) = arguments.as_str() {
                        tool.arguments.push_str(arguments);
                    } else if let Ok(arguments) = serde_json::to_string(arguments) {
                        tool.arguments.push_str(&arguments);
                    }
                }
            }
        }
    }
    Ok(())
}

pub const MAX_RESPONSES_JSON_STREAM_BYTES: usize = 16 * 1024 * 1024;

pub fn responses_json_from_sse(input: &[u8]) -> Result<Value, &'static str> {
    if input.len() > MAX_RESPONSES_JSON_STREAM_BYTES {
        return Err("Responses stream exceeded the JSON aggregation limit");
    }

    let mut remaining = input;
    let mut completed = None;
    while let Some((position, delimiter_len)) = find_frame_end(remaining) {
        process_responses_json_frame(&remaining[..position], &mut completed)?;
        remaining = &remaining[position + delimiter_len..];
    }
    if !remaining.is_empty() {
        process_responses_json_frame(remaining, &mut completed)?;
    }
    completed.ok_or("Responses stream ended without a completed response")
}

fn process_responses_json_frame(
    raw: &[u8],
    completed: &mut Option<Value>,
) -> Result<(), &'static str> {
    let Some(frame) = parse_frame(raw) else {
        return Ok(());
    };
    if frame.data == "[DONE]" {
        return Ok(());
    }
    let value: Value = serde_json::from_str(&frame.data)
        .map_err(|_| "Responses stream contained malformed JSON")?;
    match event_name(&frame, &value).as_str() {
        "error" => Err("Responses stream returned an error event"),
        "response.completed" => {
            if completed.is_some() {
                return Err("Responses stream contained multiple completed responses");
            }
            let response = value
                .get("response")
                .filter(|response| {
                    response.get("object").and_then(Value::as_str) == Some("response")
                        && response.get("output").is_some_and(Value::is_array)
                        && matches!(
                            response.get("status").and_then(Value::as_str),
                            Some("completed" | "incomplete")
                        )
                })
                .cloned()
                .ok_or("Responses stream contained a malformed completed response")?;
            *completed = Some(response);
            Ok(())
        }
        _ => Ok(()),
    }
}

fn format_openai(value: &Value) -> String {
    format!("data: {}\n\n", value)
}

fn format_anthropic(event: &str, value: &Value) -> String {
    format!("event: {event}\ndata: {value}\n\n")
}

fn openai_stop_reason(reason: &str) -> &'static str {
    match reason {
        "length" => "max_tokens",
        "tool_calls" | "function_call" => "tool_use",
        _ => "end_turn",
    }
}

fn anthropic_stop_reason(reason: &str) -> &'static str {
    match reason {
        "max_tokens" => "length",
        "tool_use" => "tool_calls",
        _ => "stop",
    }
}

struct AnthropicToOpenAi {
    model: String,
    include_usage: bool,
    id: String,
    created: i64,
    started: bool,
    finished: bool,
    done_sent: bool,
    input_tokens: u64,
    output_tokens: u64,
    tool_indices: BTreeMap<u64, usize>,
    next_tool_index: usize,
}

impl AnthropicToOpenAi {
    fn new(model: String, include_usage: bool) -> Self {
        Self {
            model,
            include_usage,
            id: "chatcmpl-d-router".to_owned(),
            created: chrono::Utc::now().timestamp(),
            started: false,
            finished: false,
            done_sent: false,
            input_tokens: 0,
            output_tokens: 0,
            tool_indices: BTreeMap::new(),
            next_tool_index: 0,
        }
    }

    fn ensure_started(&mut self, value: &Value) -> Vec<String> {
        if self.started {
            return Vec::new();
        }
        self.started = true;
        if let Some(id) = value.pointer("/message/id").and_then(Value::as_str) {
            self.id = id.to_owned();
        }
        self.input_tokens = value
            .pointer("/message/usage/input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        vec![format_openai(&json!({
            "id": self.id,
            "object":"chat.completion.chunk",
            "created":self.created,
            "model":self.model,
            "choices":[{"index":0,"delta":{"role":"assistant"},"finish_reason":Value::Null}]
        }))]
    }

    fn chunk(&self, delta: Value) -> String {
        format_openai(&json!({
            "id":self.id,
            "object":"chat.completion.chunk",
            "created":self.created,
            "model":self.model,
            "choices":[{"index":0,"delta":delta,"finish_reason":Value::Null}]
        }))
    }

    fn process(&mut self, frame: &SseFrame) -> Vec<String> {
        if frame.data.trim() == "[DONE]" {
            return self.finish();
        }
        let Ok(value) = serde_json::from_str::<Value>(&frame.data) else {
            return Vec::new();
        };
        let event = event_name(frame, &value);
        if event == "error" {
            return vec![format!(
                "data: {}\n\n",
                json!({"error":value.get("error").cloned().unwrap_or(value)})
            )];
        }
        let mut output = self.ensure_started(&value);
        match event.as_str() {
            "content_block_delta" => {
                let index = value.get("index").and_then(Value::as_u64).unwrap_or(0);
                let delta = value.get("delta").unwrap_or(&Value::Null);
                match delta.get("type").and_then(Value::as_str).unwrap_or("") {
                    "text_delta" => {
                        if let Some(text) = delta.get("text").and_then(Value::as_str)
                            && !text.is_empty()
                        {
                            output.push(self.chunk(json!({"content":text})));
                        }
                    }
                    "input_json_delta" => {
                        let tool_index = *self.tool_indices.entry(index).or_insert_with(|| {
                            let current = self.next_tool_index;
                            self.next_tool_index += 1;
                            current
                        });
                        if let Some(partial) = delta.get("partial_json").and_then(Value::as_str)
                            && !partial.is_empty()
                        {
                            output.push(self.chunk(json!({"tool_calls":[{
                                "index":tool_index,
                                "function":{"arguments":partial}
                            }]})));
                        }
                    }
                    _ => {}
                }
            }
            "content_block_start" => {
                let index = value.get("index").and_then(Value::as_u64).unwrap_or(0);
                let block = value.get("content_block").unwrap_or(&Value::Null);
                match block.get("type").and_then(Value::as_str).unwrap_or("") {
                    "text" => {
                        if let Some(text) = block.get("text").and_then(Value::as_str)
                            && !text.is_empty()
                        {
                            output.push(self.chunk(json!({"content":text})));
                        }
                    }
                    "tool_use" => {
                        let tool_index = *self.tool_indices.entry(index).or_insert_with(|| {
                            let current = self.next_tool_index;
                            self.next_tool_index += 1;
                            current
                        });
                        let arguments = block
                            .get("input")
                            .filter(|input| {
                                !input.as_object().is_some_and(serde_json::Map::is_empty)
                            })
                            .map(Value::to_string)
                            .unwrap_or_default();
                        output.push(self.chunk(json!({"tool_calls":[{
                            "index":tool_index,
                            "id":block.get("id").and_then(Value::as_str).unwrap_or("tool_call"),
                            "type":"function",
                            "function":{
                                "name":block.get("name").and_then(Value::as_str).unwrap_or("tool"),
                                "arguments":arguments
                            }
                        }]})));
                    }
                    _ => {}
                }
            }
            "message_start" => {
                self.input_tokens = value
                    .pointer("/message/usage/input_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(self.input_tokens);
            }
            "message_delta" => {
                self.output_tokens = value
                    .pointer("/usage/output_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(self.output_tokens);
                let reason = value
                    .pointer("/delta/stop_reason")
                    .and_then(Value::as_str)
                    .map(anthropic_stop_reason)
                    .unwrap_or("stop");
                output.extend(self.finish_with_reason(reason));
            }
            "message_stop" => {
                output.extend(self.finish());
            }
            _ => {}
        }
        output
    }

    fn finish_with_reason(&mut self, reason: &str) -> Vec<String> {
        if self.finished {
            return Vec::new();
        }
        self.finished = true;
        let mut output = Vec::new();
        output.push(format_openai(&json!({
            "id":self.id,
            "object":"chat.completion.chunk",
            "created":self.created,
            "model":self.model,
            "choices":[{"index":0,"delta":{},"finish_reason":reason}]
        })));
        if self.include_usage {
            output.push(format_openai(&json!({
                "id":self.id,
                "object":"chat.completion.chunk",
                "created":self.created,
                "model":self.model,
                "choices":[],
                "usage":{
                    "prompt_tokens":self.input_tokens,
                    "completion_tokens":self.output_tokens,
                    "total_tokens":self.input_tokens + self.output_tokens
                }
            })));
        }
        output
    }

    fn finish(&mut self) -> Vec<String> {
        if self.done_sent || !self.started {
            return Vec::new();
        }
        let mut output = Vec::new();
        if !self.finished {
            output.extend(self.finish_with_reason("stop"));
        }
        output.push("data: [DONE]\n\n".to_owned());
        self.done_sent = true;
        output
    }
}

struct ToolBlock {
    block_index: usize,
    id: String,
    name: String,
    started: bool,
}

struct OpenAiToLegacy {
    model: String,
    id: String,
    created: i64,
    done_sent: bool,
}

impl OpenAiToLegacy {
    fn new(model: String) -> Self {
        Self {
            model,
            id: format!("cmpl-{}", uuid::Uuid::new_v4().simple()),
            created: chrono::Utc::now().timestamp(),
            done_sent: false,
        }
    }

    fn update_envelope(&mut self, value: &Value) {
        if let Some(id) = value.get("id").and_then(Value::as_str) {
            let suffix = id.strip_prefix("chatcmpl-").unwrap_or(id);
            self.id = format!("cmpl-{suffix}");
        }
        if let Some(created) = value.get("created").and_then(Value::as_i64) {
            self.created = created;
        }
    }

    fn chunk(&self, choices: Value, usage: Option<Value>) -> String {
        let mut value = json!({
            "id":self.id,
            "object":"text_completion.chunk",
            "created":self.created,
            "model":self.model,
            "choices":choices
        });
        if let Some(usage) = usage {
            value["usage"] = usage;
        }
        format_openai(&value)
    }

    fn failure(&mut self, message: &str) -> Vec<String> {
        self.done_sent = true;
        vec![
            format_openai(
                &json!({"error":{"message":message,"type":"unsupported_response_error","code":"unsupported_response"}}),
            ),
            "data: [DONE]\n\n".to_owned(),
        ]
    }

    fn finish(&mut self) -> Vec<String> {
        if self.done_sent {
            return Vec::new();
        }
        self.done_sent = true;
        vec!["data: [DONE]\n\n".to_owned()]
    }

    fn process(&mut self, frame: &SseFrame) -> Vec<String> {
        if self.done_sent {
            return Vec::new();
        }
        if frame.data.trim() == "[DONE]" {
            return self.finish();
        }
        let Ok(value) = serde_json::from_str::<Value>(&frame.data) else {
            return self.failure("Provider returned malformed streaming JSON");
        };
        self.update_envelope(&value);
        if let Some(error) = value.get("error") {
            self.done_sent = true;
            return vec![
                format_openai(&json!({"error":error})),
                "data: [DONE]\n\n".to_owned(),
            ];
        }
        let Some(choices) = value.get("choices").and_then(Value::as_array) else {
            return self.failure("Provider returned a malformed Chat Completions stream chunk");
        };
        if choices.is_empty() {
            let Some(usage) = value.get("usage") else {
                return Vec::new();
            };
            let input_tokens = usage
                .get("prompt_tokens")
                .or_else(|| usage.get("input_tokens"))
                .and_then(Value::as_u64);
            let output_tokens = usage
                .get("completion_tokens")
                .or_else(|| usage.get("output_tokens"))
                .and_then(Value::as_u64);
            if let (Some(input_tokens), Some(output_tokens)) = (input_tokens, output_tokens) {
                let usage = json!({
                    "prompt_tokens":input_tokens,
                    "completion_tokens":output_tokens,
                    "total_tokens":usage.get("total_tokens").and_then(Value::as_u64)
                        .unwrap_or_else(|| input_tokens.saturating_add(output_tokens))
                });
                return vec![self.chunk(json!([]), Some(usage))];
            }
            return Vec::new();
        }
        if choices.len() != 1 {
            return self.failure("Only one choice can be represented by legacy Text Completions");
        }
        let choice = &choices[0];
        let delta = choice.get("delta").unwrap_or(&Value::Null);
        if delta
            .get("tool_calls")
            .and_then(Value::as_array)
            .is_some_and(|calls| !calls.is_empty())
            || delta
                .get("function_call")
                .is_some_and(|call| !call.is_null())
        {
            return self.failure("Tool-call responses cannot be represented as text completions");
        }
        let text = match delta.get("content") {
            Some(Value::String(text)) => text.as_str(),
            Some(Value::Null) | None => "",
            Some(_) => {
                return self.failure("Provider returned non-text content in a text completion");
            }
        };
        let finish_reason = match choice.get("finish_reason") {
            Some(Value::String(reason))
                if matches!(reason.as_str(), "stop" | "length" | "content_filter") =>
            {
                Some(reason.as_str())
            }
            Some(Value::String(_)) => {
                return self.failure(
                    "Provider returned an unsupported finish reason for text completions",
                );
            }
            Some(Value::Null) | None => None,
            Some(_) => return self.failure("Provider returned a malformed finish reason"),
        };
        if text.is_empty() && finish_reason.is_none() {
            return Vec::new();
        }
        let index = choice.get("index").cloned().unwrap_or(json!(0));
        vec![self.chunk(
            json!([{
                "index":index,
                "text":text,
                "logprobs":Value::Null,
                "finish_reason":finish_reason
            }]),
            None,
        )]
    }
}

struct ResponseFunctionCall {
    output_index: usize,
    call_id: String,
    has_call_id: bool,
    name: String,
    arguments: String,
    started: bool,
}

struct OpenAiToResponses {
    model: String,
    id: String,
    created_at: i64,
    started: bool,
    completed: bool,
    sequence_number: u64,
    next_output_index: usize,
    reasoning_output_index: Option<usize>,
    reasoning_part_started: bool,
    reasoning: String,
    encrypted_content: Option<String>,
    text_output_index: Option<usize>,
    text: String,
    tool_calls: BTreeMap<u64, ResponseFunctionCall>,
    usage: Option<Value>,
    finish_reason: Option<String>,
}

impl OpenAiToResponses {
    fn new(model: String) -> Self {
        Self {
            model,
            id: format!("resp_{}", uuid::Uuid::new_v4().simple()),
            created_at: chrono::Utc::now().timestamp(),
            started: false,
            completed: false,
            sequence_number: 0,
            next_output_index: 0,
            reasoning_output_index: None,
            reasoning_part_started: false,
            reasoning: String::new(),
            encrypted_content: None,
            text_output_index: None,
            text: String::new(),
            tool_calls: BTreeMap::new(),
            usage: None,
            finish_reason: None,
        }
    }

    fn response_id_for_chat(id: &str) -> String {
        if id.starts_with("resp_") {
            id.to_owned()
        } else if let Some(suffix) = id.strip_prefix("chatcmpl-") {
            format!("resp_{suffix}")
        } else {
            format!("resp_{id}")
        }
    }

    fn id_suffix(&self) -> &str {
        self.id.strip_prefix("resp_").unwrap_or(&self.id)
    }

    fn message_id(&self) -> String {
        format!("msg_{}", self.id_suffix())
    }

    fn emit(&mut self, event: &str, mut data: Value, output: &mut Vec<String>) {
        self.sequence_number = self.sequence_number.saturating_add(1);
        data["sequence_number"] = json!(self.sequence_number);
        output.push(format!("event: {event}\ndata: {data}\n\n"));
    }

    fn response_base(&self, status: &str, output: Value, usage: Value) -> Value {
        json!({
            "id":self.id,
            "object":"response",
            "created_at":self.created_at,
            "status":status,
            "model":self.model,
            "output":output,
            "error":Value::Null,
            "incomplete_details":Value::Null,
            "usage":usage
        })
    }

    fn ensure_started(&mut self, value: &Value, output: &mut Vec<String>) {
        if self.started {
            return;
        }
        if let Some(id) = value.get("id").and_then(Value::as_str) {
            self.id = Self::response_id_for_chat(id);
        }
        if let Some(created_at) = value.get("created").and_then(Value::as_i64) {
            self.created_at = created_at;
        }
        self.started = true;
        let response = self.response_base("in_progress", json!([]), Value::Null);
        self.emit(
            "response.created",
            json!({"type":"response.created","response":response}),
            output,
        );
        let response = self.response_base("in_progress", json!([]), Value::Null);
        self.emit(
            "response.in_progress",
            json!({"type":"response.in_progress","response":response}),
            output,
        );
    }

    fn start_text(&mut self, output: &mut Vec<String>) {
        if self.text_output_index.is_some() {
            return;
        }
        let index = self.next_output_index;
        self.next_output_index = self.next_output_index.saturating_add(1);
        self.text_output_index = Some(index);
        let item_id = self.message_id();
        self.emit(
            "response.output_item.added",
            json!({
                "type":"response.output_item.added",
                "output_index":index,
                "item":{"id":item_id,"type":"message","status":"in_progress","role":"assistant","content":[]}
            }),
            output,
        );
        self.emit(
            "response.content_part.added",
            json!({
                "type":"response.content_part.added",
                "item_id":item_id,
                "output_index":index,
                "content_index":0,
                "part":{"type":"output_text","text":"","annotations":[]}
            }),
            output,
        );
    }

    fn reasoning_id(&self) -> String {
        format!("rs_{}", self.id_suffix())
    }

    fn start_reasoning(&mut self, include_summary_part: bool, output: &mut Vec<String>) {
        if self.reasoning_output_index.is_none() {
            let index = self.next_output_index;
            self.next_output_index = self.next_output_index.saturating_add(1);
            self.reasoning_output_index = Some(index);
            self.emit(
                "response.output_item.added",
                json!({
                    "type":"response.output_item.added",
                    "output_index":index,
                    "item":{"id":self.reasoning_id(),"type":"reasoning","summary":[]}
                }),
                output,
            );
        }
        if include_summary_part && !self.reasoning_part_started {
            self.reasoning_part_started = true;
            let index = self.reasoning_output_index.unwrap_or_default();
            self.emit(
                "response.reasoning_summary_part.added",
                json!({
                    "type":"response.reasoning_summary_part.added",
                    "item_id":self.reasoning_id(),
                    "output_index":index,
                    "summary_index":0,
                    "part":{"type":"summary_text","text":""}
                }),
                output,
            );
        }
    }

    fn reasoning_item(&self) -> Option<Value> {
        if self.reasoning.is_empty() && self.encrypted_content.is_none() {
            return None;
        }
        let summary = if self.reasoning.is_empty() {
            json!([])
        } else {
            json!([{"type":"summary_text","text":self.reasoning}])
        };
        let mut item = json!({
            "id":self.reasoning_id(),
            "type":"reasoning",
            "summary":summary
        });
        if let Some(encrypted_content) = &self.encrypted_content {
            item["encrypted_content"] = json!(encrypted_content);
        }
        Some(item)
    }

    fn start_tool_call(&mut self, index: u64, output: &mut Vec<String>) -> Result<(), String> {
        let Some(call) = self.tool_calls.get_mut(&index) else {
            return Err("Provider returned an invalid function call".to_owned());
        };
        if call.started || call.name.is_empty() {
            return Ok(());
        }
        if !call.has_call_id {
            call.call_id = format!("call_{index}");
            call.has_call_id = true;
        }
        call.started = true;
        let output_index = call.output_index;
        let call_id = call.call_id.clone();
        let name = call.name.clone();
        let buffered_arguments = std::mem::take(&mut call.arguments);
        let item_id = format!("fc_{call_id}");
        self.emit(
            "response.output_item.added",
            json!({
                "type":"response.output_item.added",
                "output_index":output_index,
                "item":{"id":item_id,"type":"function_call","status":"in_progress","call_id":call_id,"name":name,"arguments":""}
            }),
            output,
        );
        if !buffered_arguments.is_empty() {
            if let Some(call) = self.tool_calls.get_mut(&index) {
                call.arguments.push_str(&buffered_arguments);
            }
            self.emit(
                "response.function_call_arguments.delta",
                json!({"type":"response.function_call_arguments.delta","item_id":item_id,"output_index":output_index,"delta":buffered_arguments}),
                output,
            );
        }
        Ok(())
    }

    fn finish(&mut self) -> Vec<String> {
        self.complete()
    }

    fn process(&mut self, frame: &SseFrame) -> Vec<String> {
        if self.completed {
            return Vec::new();
        }
        if frame.data.trim() == "[DONE]" {
            return self.complete();
        }
        let value = match serde_json::from_str::<Value>(&frame.data) {
            Ok(value) => value,
            Err(_) => return self.fail("Provider returned malformed streaming JSON"),
        };
        let event = event_name(frame, &value);
        if event == "error" || value.get("error").is_some() {
            let error = value.get("error").cloned().unwrap_or(value);
            return self.fail_with_value(error);
        }
        let mut output = Vec::new();
        if let Some(usage) = value.get("usage")
            && let Some(usage) = responses_usage(usage)
        {
            self.usage = Some(usage);
        }
        let Some(choices) = value.get("choices").and_then(Value::as_array) else {
            return self.fail("Provider returned a malformed Chat Completions stream chunk");
        };
        if choices.is_empty() {
            if value.get("usage").is_some() {
                return output;
            }
            return self.fail("Provider returned a Chat Completions chunk without choices");
        }
        if choices.len() != 1 {
            return self.fail("Only one choice can be represented by Responses");
        }
        self.ensure_started(&value, &mut output);
        let choice = &choices[0];
        let delta = choice.get("delta").unwrap_or(&Value::Null);
        match delta.get("reasoning_content") {
            Some(Value::String(text)) if !text.is_empty() => {
                if self.reasoning.len().saturating_add(text.len()) > MAX_RESPONSES_REASONING_BYTES {
                    return self.fail("Provider reasoning summary exceeds the 64 KiB limit");
                }
                self.start_reasoning(true, &mut output);
                self.reasoning.push_str(text);
                let output_index = self.reasoning_output_index.unwrap_or_default();
                self.emit(
                    "response.reasoning_summary_text.delta",
                    json!({
                        "type":"response.reasoning_summary_text.delta",
                        "item_id":self.reasoning_id(),
                        "output_index":output_index,
                        "summary_index":0,
                        "delta":text
                    }),
                    &mut output,
                );
            }
            Some(Value::Null) | None | Some(Value::String(_)) => {}
            Some(_) => return self.fail("Provider returned malformed reasoning_content"),
        }
        match delta.get("encrypted_content") {
            Some(Value::String(content)) => {
                if content.len() > MAX_RESPONSES_REASONING_BYTES {
                    return self.fail("Provider encrypted_content exceeds the 64 KiB limit");
                }
                if !content.is_empty() {
                    self.start_reasoning(false, &mut output);
                    self.encrypted_content = Some(content.clone());
                }
            }
            Some(Value::Null) | None => {}
            Some(_) => return self.fail("Provider returned malformed encrypted_content"),
        }
        match delta.get("content") {
            Some(Value::String(text)) if !text.is_empty() => {
                self.start_text(&mut output);
                self.text.push_str(text);
                let item_id = self.message_id();
                let output_index = self.text_output_index.unwrap_or_default();
                self.emit(
                    "response.output_text.delta",
                    json!({
                        "type":"response.output_text.delta",
                        "item_id":item_id,
                        "output_index":output_index,
                        "content_index":0,
                        "delta":text
                    }),
                    &mut output,
                );
            }
            Some(Value::Null) | None => {}
            Some(_) => {
                return self.fail("Provider returned non-text content in a Responses stream");
            }
        }
        if delta
            .get("function_call")
            .is_some_and(|call| !call.is_null())
        {
            return self.fail("Legacy function_call deltas are not supported by Responses");
        }
        if let Some(calls) = delta.get("tool_calls") {
            let Some(calls) = calls.as_array() else {
                return self.fail("Provider returned malformed function-call deltas");
            };
            for (position, entry) in calls.iter().enumerate() {
                let index = entry
                    .get("index")
                    .and_then(Value::as_u64)
                    .unwrap_or(position as u64);
                let output_index = self.next_output_index;
                let call = self.tool_calls.entry(index).or_insert_with(|| {
                    self.next_output_index = self.next_output_index.saturating_add(1);
                    ResponseFunctionCall {
                        output_index,
                        call_id: String::new(),
                        has_call_id: false,
                        name: String::new(),
                        arguments: String::new(),
                        started: false,
                    }
                });
                if !call.started
                    && let Some(call_id) = entry.get("id").and_then(Value::as_str)
                    && !call_id.is_empty()
                {
                    call.call_id = call_id.to_owned();
                    call.has_call_id = true;
                }
                let function = entry.get("function").unwrap_or(&Value::Null);
                if let Some(name) = function.get("name").and_then(Value::as_str) {
                    call.name.push_str(name);
                }
                let arguments = match function.get("arguments") {
                    Some(Value::String(arguments)) => arguments,
                    Some(Value::Null) | None => "",
                    Some(_) => return self.fail("Provider returned malformed function arguments"),
                };
                call.arguments.push_str(arguments);
                let was_started = call.started;
                if let Err(message) = self.start_tool_call(index, &mut output) {
                    return self.fail(&message);
                }
                if was_started && !arguments.is_empty() {
                    let call = &self.tool_calls[&index];
                    self.emit(
                        "response.function_call_arguments.delta",
                        json!({
                            "type":"response.function_call_arguments.delta",
                            "item_id":format!("fc_{}",call.call_id),
                            "output_index":call.output_index,
                            "delta":arguments
                        }),
                        &mut output,
                    );
                }
            }
        }
        match choice.get("finish_reason") {
            Some(Value::String(reason)) => {
                if !matches!(
                    reason.as_str(),
                    "stop" | "length" | "tool_calls" | "function_call" | "content_filter"
                ) {
                    return self.fail("Provider returned an unsupported finish reason");
                }
                self.finish_reason = Some(reason.clone());
            }
            Some(Value::Null) | None => {}
            Some(_) => return self.fail("Provider returned a malformed finish reason"),
        }
        output
    }

    fn finish_items(&mut self, output: &mut Vec<String>) -> Result<(), String> {
        if let Some(index) = self.reasoning_output_index {
            let item_id = self.reasoning_id();
            if self.reasoning_part_started {
                self.emit(
                    "response.reasoning_summary_text.done",
                    json!({
                        "type":"response.reasoning_summary_text.done",
                        "item_id":item_id,
                        "output_index":index,
                        "summary_index":0,
                        "text":self.reasoning
                    }),
                    output,
                );
                self.emit(
                    "response.reasoning_summary_part.done",
                    json!({
                        "type":"response.reasoning_summary_part.done",
                        "item_id":item_id,
                        "output_index":index,
                        "summary_index":0,
                        "part":{"type":"summary_text","text":self.reasoning}
                    }),
                    output,
                );
            }
            if let Some(item) = self.reasoning_item() {
                self.emit(
                    "response.output_item.done",
                    json!({"type":"response.output_item.done","output_index":index,"item":item}),
                    output,
                );
            }
        }
        if let Some(index) = self.text_output_index {
            let item_id = self.message_id();
            self.emit(
                "response.output_text.done",
                json!({
                    "type":"response.output_text.done",
                    "item_id":item_id,
                    "output_index":index,
                    "content_index":0,
                    "text":self.text
                }),
                output,
            );
            self.emit(
                "response.content_part.done",
                json!({
                    "type":"response.content_part.done",
                    "item_id":item_id,
                    "output_index":index,
                    "content_index":0,
                    "part":{"type":"output_text","text":self.text,"annotations":[]}
                }),
                output,
            );
            self.emit(
                "response.output_item.done",
                json!({
                    "type":"response.output_item.done",
                    "output_index":index,
                    "item":{"id":item_id,"type":"message","status":"completed","role":"assistant","content":[{"type":"output_text","text":self.text,"annotations":[]}]}
                }),
                output,
            );
        }
        let calls = self
            .tool_calls
            .iter()
            .map(|(index, call)| {
                (
                    *index,
                    call.output_index,
                    call.call_id.clone(),
                    call.name.clone(),
                    call.arguments.clone(),
                    call.started,
                )
            })
            .collect::<Vec<_>>();
        for (_, output_index, call_id, name, arguments, started) in calls {
            if !started {
                return Err("Provider returned a function call without a name".to_owned());
            }
            let item_id = format!("fc_{call_id}");
            self.emit(
                "response.function_call_arguments.done",
                json!({"type":"response.function_call_arguments.done","item_id":item_id,"output_index":output_index,"arguments":arguments}),
                output,
            );
            self.emit(
                "response.output_item.done",
                json!({
                    "type":"response.output_item.done",
                    "output_index":output_index,
                    "item":{"id":item_id,"type":"function_call","status":"completed","call_id":call_id,"name":name,"arguments":arguments}
                }),
                output,
            );
        }
        Ok(())
    }

    fn completed_response(&self) -> Value {
        let finish_reason = self.finish_reason.as_deref().unwrap_or("stop");
        let (status, incomplete_details) = match finish_reason {
            "length" => ("incomplete", json!({"reason":"max_output_tokens"})),
            "content_filter" => ("incomplete", json!({"reason":"content_filter"})),
            _ => ("completed", Value::Null),
        };
        let mut output = Vec::new();
        if let Some(index) = self.reasoning_output_index
            && let Some(item) = self.reasoning_item()
        {
            output.push((index, item));
        }
        if let Some(index) = self.text_output_index {
            output.push((
                index,
                json!({
                    "id":self.message_id(),
                    "type":"message",
                    "status":"completed",
                    "role":"assistant",
                    "content":[{"type":"output_text","text":self.text,"annotations":[]}]
                }),
            ));
        }
        for call in self.tool_calls.values() {
            output.push((
                call.output_index,
                json!({
                    "id":format!("fc_{}",call.call_id),
                    "type":"function_call",
                    "status":"completed",
                    "call_id":call.call_id,
                    "name":call.name,
                    "arguments":call.arguments
                }),
            ));
        }
        output.sort_by_key(|(index, _)| *index);
        self.response_base(
            status,
            json!(output.into_iter().map(|(_, item)| item).collect::<Vec<_>>()),
            self.usage.clone().unwrap_or(Value::Null),
        )
        .as_object()
        .map(|response| {
            let mut response = response.clone();
            response.insert("incomplete_details".to_owned(), incomplete_details);
            Value::Object(response)
        })
        .unwrap_or(Value::Null)
    }

    fn complete(&mut self) -> Vec<String> {
        if self.completed {
            return Vec::new();
        }
        let mut output = Vec::new();
        self.ensure_started(&Value::Null, &mut output);
        if self.reasoning_output_index.is_none()
            && self.text_output_index.is_none()
            && self.tool_calls.is_empty()
        {
            self.start_text(&mut output);
        }
        if let Err(message) = self.finish_items(&mut output) {
            output.extend(self.fail(&message));
            return output;
        }
        let response = self.completed_response();
        self.emit(
            "response.completed",
            json!({"type":"response.completed","response":response}),
            &mut output,
        );
        self.completed = true;
        output
    }

    fn fail(&mut self, message: &str) -> Vec<String> {
        self.fail_with_value(
            json!({"message":message,"type":"upstream_error","code":"invalid_response"}),
        )
    }

    fn fail_with_value(&mut self, error: Value) -> Vec<String> {
        if self.completed {
            return Vec::new();
        }
        let mut output = Vec::new();
        let error = if error.is_object() {
            error
        } else {
            json!({"message":"Provider returned an invalid error event","type":"upstream_error"})
        };
        self.emit("error", json!({"type":"error","error":error}), &mut output);
        self.completed = true;
        output
    }
}

fn responses_usage(usage: &Value) -> Option<Value> {
    let input_tokens = usage
        .get("prompt_tokens")
        .or_else(|| usage.get("input_tokens"))
        .and_then(Value::as_u64)?;
    let output_tokens = usage
        .get("completion_tokens")
        .or_else(|| usage.get("output_tokens"))
        .and_then(Value::as_u64)?;
    Some(json!({
        "input_tokens":input_tokens,
        "output_tokens":output_tokens,
        "total_tokens":usage.get("total_tokens").and_then(Value::as_u64)
            .unwrap_or_else(|| input_tokens.saturating_add(output_tokens))
    }))
}

struct OpenAiToAnthropic {
    model: String,
    id: String,
    started: bool,
    finished: bool,
    next_block_index: usize,
    text_block: Option<usize>,
    open_blocks: BTreeSet<usize>,
    tools: BTreeMap<u64, ToolBlock>,
    input_tokens: u64,
    output_tokens: u64,
    finish_reason: Option<String>,
}

impl OpenAiToAnthropic {
    fn new(model: String) -> Self {
        Self {
            model,
            id: "msg_d_router".to_owned(),
            started: false,
            finished: false,
            next_block_index: 0,
            text_block: None,
            open_blocks: BTreeSet::new(),
            tools: BTreeMap::new(),
            input_tokens: 0,
            output_tokens: 0,
            finish_reason: None,
        }
    }

    fn ensure_started(&mut self, value: &Value) -> Vec<String> {
        if self.started {
            return Vec::new();
        }
        self.started = true;
        if let Some(id) = value.get("id").and_then(Value::as_str) {
            self.id = id.to_owned();
        }
        self.input_tokens = value
            .pointer("/usage/prompt_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        vec![format_anthropic(
            "message_start",
            &json!({"type":"message_start","message":{
                "id":self.id,"type":"message","role":"assistant","model":self.model,
                "content":[],"stop_reason":Value::Null,"stop_sequence":Value::Null,
                "usage":{"input_tokens":self.input_tokens,"output_tokens":0}
            }}),
        )]
    }

    fn process(&mut self, frame: &SseFrame) -> Vec<String> {
        if frame.data.trim() == "[DONE]" {
            return self.finish();
        }
        let Ok(value) = serde_json::from_str::<Value>(&frame.data) else {
            return Vec::new();
        };
        if let Some(error) = value.get("error") {
            return vec![format_anthropic(
                "error",
                &json!({"type":"error","error":error}),
            )];
        }
        let mut output = self.ensure_started(&value);
        self.input_tokens = value
            .pointer("/usage/prompt_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(self.input_tokens);
        self.output_tokens = value
            .pointer("/usage/completion_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(self.output_tokens);
        let Some(choice) = value.pointer("/choices/0") else {
            return output;
        };
        let delta = choice.get("delta").unwrap_or(&Value::Null);
        if let Some(text) = delta.get("content").and_then(Value::as_str)
            && !text.is_empty()
        {
            let index = *self.text_block.get_or_insert_with(|| {
                let index = self.next_block_index;
                self.next_block_index += 1;
                self.open_blocks.insert(index);
                output.push(format_anthropic(
                    "content_block_start",
                    &json!({"type":"content_block_start","index":index,"content_block":{"type":"text","text":""}}),
                ));
                index
            });
            output.push(format_anthropic(
                "content_block_delta",
                &json!({"type":"content_block_delta","index":index,"delta":{"type":"text_delta","text":text}}),
            ));
        }
        if let Some(tool_calls) = delta.get("tool_calls").and_then(Value::as_array) {
            for (position, call) in tool_calls.iter().enumerate() {
                let source_index = call
                    .get("index")
                    .and_then(Value::as_u64)
                    .unwrap_or(position as u64);
                let entry = self.tools.entry(source_index).or_insert_with(|| {
                    let index = self.next_block_index;
                    self.next_block_index += 1;
                    ToolBlock {
                        block_index: index,
                        id: String::new(),
                        name: String::new(),
                        started: false,
                    }
                });
                if let Some(id) = call.get("id").and_then(Value::as_str)
                    && !id.is_empty()
                {
                    entry.id = id.to_owned();
                }
                if let Some(name) = call.pointer("/function/name").and_then(Value::as_str)
                    && !name.is_empty()
                {
                    entry.name.push_str(name);
                }
                if !entry.started && (!entry.id.is_empty() || !entry.name.is_empty()) {
                    entry.started = true;
                    let id = if entry.id.is_empty() {
                        "tool_call"
                    } else {
                        entry.id.as_str()
                    };
                    let name = if entry.name.is_empty() {
                        "tool"
                    } else {
                        entry.name.as_str()
                    };
                    self.open_blocks.insert(entry.block_index);
                    output.push(format_anthropic(
                        "content_block_start",
                        &json!({"type":"content_block_start","index":entry.block_index,"content_block":{"type":"tool_use","id":id,"name":name,"input":{}}}),
                    ));
                }
                if let Some(arguments) = call
                    .pointer("/function/arguments")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
                    && entry.started
                {
                    output.push(format_anthropic(
                        "content_block_delta",
                        &json!({"type":"content_block_delta","index":entry.block_index,"delta":{"type":"input_json_delta","partial_json":arguments}}),
                    ));
                }
            }
        }
        if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
            self.finish_reason = Some(reason.to_owned());
        }
        output
    }

    fn finish_with_reason(&mut self, reason: &str) -> Vec<String> {
        if self.finished {
            return Vec::new();
        }
        self.finished = true;
        let mut output = Vec::new();
        for index in std::mem::take(&mut self.open_blocks) {
            output.push(format_anthropic(
                "content_block_stop",
                &json!({"type":"content_block_stop","index":index}),
            ));
        }
        output.push(format_anthropic(
            "message_delta",
            &json!({"type":"message_delta","delta":{
                "stop_reason":openai_stop_reason(reason),"stop_sequence":Value::Null
            },"usage":{"output_tokens":self.output_tokens}}),
        ));
        output.push(format_anthropic(
            "message_stop",
            &json!({"type":"message_stop"}),
        ));
        output
    }

    fn finish(&mut self) -> Vec<String> {
        if !self.started {
            return Vec::new();
        }
        let mut output = self.ensure_started(&Value::Null);
        let reason = self
            .finish_reason
            .clone()
            .unwrap_or_else(|| "stop".to_owned());
        output.extend(self.finish_with_reason(&reason));
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drain(translator: &mut SseTranslator, chunks: &[&[u8]]) -> String {
        for chunk in chunks {
            translator.push(chunk);
        }
        translator.finish();
        let mut output = String::new();
        while let Some(bytes) = translator.outputs.pop_front() {
            output.push_str(&String::from_utf8(bytes).unwrap());
        }
        output
    }

    fn events(output: &str) -> Vec<(String, Value)> {
        output
            .split("\n\n")
            .filter_map(|frame| {
                let mut event = String::new();
                let mut data = String::new();
                for line in frame.lines() {
                    if let Some(value) = line.strip_prefix("event: ") {
                        event = value.to_owned();
                    } else if let Some(value) = line.strip_prefix("data: ") {
                        data = value.to_owned();
                    }
                }
                if data.is_empty() || data == "[DONE]" {
                    None
                } else {
                    Some((event, serde_json::from_str(&data).unwrap()))
                }
            })
            .collect()
    }

    #[test]
    fn sse_content_detector_distinguishes_empty_content_and_usage_streams() {
        let mut empty = SseContentDetector::default();
        for chunk in [
            b"data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"},\"finish_reason\":null}]}\n\n".as_slice(),
            b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            b"data: [DONE]\n\n",
        ] {
            assert_eq!(empty.push(chunk), SseContentSignal::Empty);
        }
        assert_eq!(empty.finish(), SseContentSignal::Empty);

        let mut content = SseContentDetector::default();
        let frame =
            b"data: {\"choices\":[{\"delta\":{\"content\":\"hello\"},\"finish_reason\":null}]}\n\n";
        for chunk in frame.chunks(3) {
            content.push(chunk);
        }
        assert_eq!(content.finish(), SseContentSignal::Content);

        let mut usage = SseContentDetector::default();
        usage.push(b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3}}\n\n");
        assert_eq!(usage.finish(), SseContentSignal::Opaque);
    }

    #[test]
    fn sse_content_detector_handles_anthropic_tool_use_and_preserves_unknown_streams() {
        let mut empty = SseContentDetector::default();
        empty.push(b"event: message_start\ndata: {\"type\":\"message_start\"}\n\n");
        empty.push(b"event: content_block_start\ndata: {\"type\":\"content_block_start\",\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n");
        empty.push(b"event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n");
        assert_eq!(empty.finish(), SseContentSignal::Empty);

        let mut tool = SseContentDetector::default();
        tool.push(b"event: content_block_start\ndata: {\"type\":\"content_block_start\",\"content_block\":{\"type\":\"tool_use\",\"name\":\"lookup\",\"input\":{}}}\n\n");
        assert_eq!(tool.finish(), SseContentSignal::Content);

        let mut unknown = SseContentDetector::default();
        unknown.push(b"data: provider-specific frame\n\n");
        assert_eq!(unknown.finish(), SseContentSignal::Opaque);
    }

    #[test]
    fn openai_stream_becomes_responses_lifecycle_text_tool_and_usage_events() {
        let mut translator = SseTranslator::new(StreamMode::OpenAiToResponses {
            model: "public-model".to_owned(),
        });
        let chunks = [
            json!({"id":"chatcmpl-42","created":123,"choices":[{"delta":{"role":"assistant"},"finish_reason":null}]}),
            json!({"choices":[{"delta":{"content":"hello"},"finish_reason":null}]}),
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"lookup","arguments":"{\"city\":"}}]},"finish_reason":null}]}),
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"true}"}}]},"finish_reason":null}]}),
            json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]}),
            json!({"choices":[],"usage":{"prompt_tokens":5,"completion_tokens":3,"total_tokens":8}}),
        ];
        let input = chunks
            .iter()
            .map(|value| format!("data: {value}\n\n"))
            .collect::<String>();
        let input = format!("{input}data: [DONE]\n\n");
        let output = drain(&mut translator, &[input.as_bytes()]);
        let events = events(&output);
        assert_eq!(events[0].0, "response.created");
        assert_eq!(events[1].0, "response.in_progress");
        assert!(
            events
                .iter()
                .any(|(event, _)| event == "response.output_text.delta")
        );
        assert!(
            events
                .iter()
                .any(|(event, _)| event == "response.function_call_arguments.delta")
        );
        let completed = events.last().unwrap();
        assert_eq!(completed.0, "response.completed");
        assert_eq!(completed.1["response"]["id"], "resp_42");
        assert_eq!(completed.1["response"]["model"], "public-model");
        assert_eq!(
            completed.1["response"]["output"][0]["content"][0]["text"],
            "hello"
        );
        assert_eq!(completed.1["response"]["output"][1]["call_id"], "call_1");
        assert_eq!(
            completed.1["response"]["output"][1]["arguments"],
            "{\"city\":true}"
        );
        assert_eq!(completed.1["response"]["usage"]["total_tokens"], 8);
        let sequence_numbers = events
            .iter()
            .map(|(_, value)| value["sequence_number"].as_u64().unwrap())
            .collect::<Vec<_>>();
        assert!(sequence_numbers.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(!output.contains("data: [DONE]"));
    }

    #[test]
    fn responses_stream_emits_reasoning_summary_and_opaque_encrypted_state() {
        let mut translator = SseTranslator::new(StreamMode::OpenAiToResponses {
            model: "public-model".to_owned(),
        });
        let chunks = [
            json!({"id":"chatcmpl-r","choices":[{"delta":{"reasoning_content":"Plan ","encrypted_content":"opaque-state"},"finish_reason":null}]}),
            json!({"choices":[{"delta":{"reasoning_content":"done","content":"answer"},"finish_reason":"stop"}]}),
        ];
        let input = chunks
            .iter()
            .map(|value| format!("data: {value}\n\n"))
            .collect::<String>();
        let output = drain(&mut translator, &[input.as_bytes()]);
        let events = events(&output);
        assert!(
            events
                .iter()
                .any(|(event, _)| event == "response.reasoning_summary_text.delta")
        );
        assert!(
            events
                .iter()
                .any(|(event, _)| event == "response.reasoning_summary_text.done")
        );
        let completed = events.last().unwrap();
        assert_eq!(completed.0, "response.completed");
        assert_eq!(completed.1["response"]["output"][0]["type"], "reasoning");
        assert_eq!(
            completed.1["response"]["output"][0]["summary"][0]["text"],
            "Plan done"
        );
        assert_eq!(
            completed.1["response"]["output"][0]["encrypted_content"],
            "opaque-state"
        );
        assert_eq!(
            completed.1["response"]["output"][1]["content"][0]["text"],
            "answer"
        );
    }

    #[test]
    fn responses_stream_rejects_oversized_reasoning_without_completion() {
        let mut translator = SseTranslator::new(StreamMode::OpenAiToResponses {
            model: "public-model".to_owned(),
        });
        let oversized = "x".repeat(MAX_RESPONSES_REASONING_BYTES + 1);
        let input = format!(
            "data: {}\n\n",
            json!({"choices":[{"delta":{"reasoning_content":oversized},"finish_reason":null}]})
        );
        let output = drain(&mut translator, &[input.as_bytes()]);
        let events = events(&output);
        assert_eq!(events.last().unwrap().0, "error");
        assert!(
            events
                .iter()
                .all(|(event, _)| event != "response.completed")
        );
    }

    #[test]
    fn responses_stream_reports_incomplete_function_calls_as_errors() {
        let mut translator = SseTranslator::new(StreamMode::OpenAiToResponses {
            model: "public-model".to_owned(),
        });
        let input = format!(
            "data: {}\n\ndata: [DONE]\n\n",
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_missing_name","function":{"arguments":"{}"}}]},"finish_reason":null}]})
        );
        let output = drain(&mut translator, &[input.as_bytes()]);
        let events = events(&output);
        assert_eq!(events.last().unwrap().0, "error");
        assert!(
            events
                .iter()
                .all(|(event, _)| event != "response.completed")
        );
        assert!(
            events.last().unwrap().1["error"]["message"]
                .as_str()
                .unwrap()
                .contains("without a name")
        );
    }

    #[test]
    fn anthropic_stream_becomes_openai_text_and_tool_chunks() {
        let mut translator = SseTranslator::new(StreamMode::AnthropicToOpenAi {
            model: "public-model".to_owned(),
            include_usage: true,
        });
        let input = [
            ("message_start", json!({"type":"message_start","message":{"id":"msg_1","usage":{"input_tokens":5}}})),
            ("content_block_delta", json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hello"}})),
            ("content_block_start", json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_1","name":"lookup","input":{}}})),
            ("content_block_delta", json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"q\":\"x\"}"}})),
            ("message_delta", json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":3}})),
            ("message_stop", json!({"type":"message_stop"})),
        ]
        .iter()
        .map(|(event, value)| format!("event: {event}\ndata: {value}\n\n"))
        .collect::<String>();
        let output = drain(&mut translator, &[input.as_bytes()]);
        assert!(output.contains("data: [DONE]"));
        assert_eq!(output.matches("data: [DONE]").count(), 1);
        let chunks = output
            .split("\n\n")
            .filter_map(|frame| frame.strip_prefix("data: "))
            .filter(|data| *data != "[DONE]")
            .map(|data| serde_json::from_str::<Value>(data).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(chunks[0]["choices"][0]["delta"]["role"], "assistant");
        assert!(
            chunks
                .iter()
                .any(|chunk| chunk["choices"][0]["delta"]["content"] == "hello")
        );
        assert!(chunks.iter().any(
            |chunk| chunk["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"]
                == "{\"q\":\"x\"}"
        ));
        assert!(
            chunks
                .iter()
                .any(|chunk| chunk["choices"][0]["finish_reason"] == "tool_calls")
        );
        assert!(
            chunks
                .iter()
                .any(|chunk| chunk["usage"]["total_tokens"] == 8)
        );
    }

    #[test]
    fn openai_stream_becomes_anthropic_events_with_tool_arguments() {
        let mut translator = SseTranslator::new(StreamMode::OpenAiToAnthropic {
            model: "alias".to_owned(),
        });
        let input = [
            json!({"id":"chatcmpl-1","model":"upstream","choices":[{"delta":{"role":"assistant","content":"Hi"},"finish_reason":null}]}),
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"lookup","arguments":"{\"q\":"}}]},"finish_reason":null}]}),
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"x\"}"}}]},"finish_reason":null}]}),
            json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]}),
            json!({"choices":[],"usage":{"prompt_tokens":5,"completion_tokens":9,"total_tokens":14}}),
        ]
        .iter()
        .map(|value| format!("data: {value}\n\n"))
        .collect::<String>();
        let input = format!("{input}data: [DONE]\n\n");
        let output = drain(&mut translator, &[input.as_bytes()]);
        let events = events(&output);
        assert_eq!(events[0].0, "message_start");
        assert_eq!(events[0].1["message"]["model"], "alias");
        assert!(
            events.iter().any(
                |(name, value)| name == "content_block_delta" && value["delta"]["text"] == "Hi"
            )
        );
        assert!(
            events
                .iter()
                .any(|(name, value)| name == "content_block_start"
                    && value["content_block"]["name"] == "lookup")
        );
        assert!(
            events
                .iter()
                .any(|(name, value)| name == "content_block_delta"
                    && value["delta"]["partial_json"] == "{\"q\":")
        );
        assert!(
            events.iter().any(|(name, value)| name == "message_delta"
                && value["delta"]["stop_reason"] == "tool_use")
        );
        assert!(
            events.iter().any(
                |(name, value)| name == "message_delta" && value["usage"]["output_tokens"] == 9
            )
        );
        assert_eq!(events.last().unwrap().0, "message_stop");
    }

    #[test]
    fn parser_handles_crlf_and_splits_inside_a_utf8_character() {
        let mut translator = SseTranslator::new(StreamMode::AnthropicToOpenAi {
            model: "alias".to_owned(),
            include_usage: false,
        });
        let input = "event: content_block_delta\r\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"café\"}}\r\n\r\n";
        let bytes = input.as_bytes();
        let split = bytes.iter().position(|byte| *byte == 0xc3).unwrap() + 1;
        let output = drain(&mut translator, &[&bytes[..split], &bytes[split..]]);
        assert!(output.contains("café"));
        assert!(output.contains("chat.completion.chunk"));
    }

    #[test]
    fn anthropic_passthrough_rewrites_public_model_name() {
        let mut translator = SseTranslator::new(StreamMode::AnthropicPassthrough {
            model: "public".to_owned(),
        });
        let input = b"event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"model\":\"vendor-model\"}}\n\n";
        let output = drain(&mut translator, &[input]);
        let parsed = events(&output);
        assert_eq!(parsed[0].1["message"]["model"], "public");
    }

    #[tokio::test]
    async fn tracks_openai_compatible_usage_from_mock_stream_without_changing_bytes() {
        let input = b"data: {\"choices\":[{\"delta\":{\"content\":\"message-content-canary\"}}]}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":11,\"prompt_tokens_details\":{\"cached_tokens\":4},\"completion_tokens\":7,\"completion_tokens_details\":{\"reasoning_tokens\":2},\"total_tokens\":18}}\n\ndata: [DONE]\n\n";
        let chunks = input
            .chunks(17)
            .map(|chunk| Ok::<_, reqwest::Error>(Bytes::copy_from_slice(chunk)))
            .collect::<Vec<_>>();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let tracked = track_usage(stream::iter(chunks), move |usage| async move {
            sender.send(usage).unwrap();
        });
        futures_util::pin_mut!(tracked);
        let mut forwarded = Vec::new();
        while let Some(chunk) = tracked.next().await {
            forwarded.extend_from_slice(&chunk.unwrap());
        }

        assert_eq!(forwarded, input);
        assert_eq!(
            receiver.await.unwrap(),
            TokenUsage {
                input_tokens: 11,
                output_tokens: 7,
                input_tokens_reported: true,
                output_tokens_reported: true,
                cached_input_tokens: Some(4),
                cache_creation_input_tokens: None,
                reasoning_output_tokens: Some(2),
            }
        );
    }

    #[tokio::test]
    async fn tracks_anthropic_message_usage_from_mock_stream() {
        let input = b"event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":13,\"cache_read_input_tokens\":99,\"cache_creation_input_tokens\":7}}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"message-content-canary\"}}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":9}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
        let chunks = input
            .chunks(19)
            .map(|chunk| Ok::<_, reqwest::Error>(Bytes::copy_from_slice(chunk)))
            .collect::<Vec<_>>();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let tracked = track_usage(stream::iter(chunks), move |usage| async move {
            sender.send(usage).unwrap();
        });
        futures_util::pin_mut!(tracked);
        let mut forwarded = Vec::new();
        while let Some(chunk) = tracked.next().await {
            forwarded.extend_from_slice(&chunk.unwrap());
        }

        assert_eq!(forwarded, input);
        assert_eq!(
            receiver.await.unwrap(),
            TokenUsage {
                input_tokens: 13,
                output_tokens: 9,
                input_tokens_reported: true,
                output_tokens_reported: true,
                cached_input_tokens: Some(99),
                cache_creation_input_tokens: Some(7),
                reasoning_output_tokens: None,
            }
        );
    }

    #[tokio::test]
    async fn tracks_nested_responses_usage_and_preserves_reported_zero() {
        let input = b"event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":10,\"input_tokens_details\":{\"cached_tokens\":0},\"output_tokens\":6,\"output_tokens_details\":{\"reasoning_tokens\":3}}}}\n\n";
        let chunks = input
            .chunks(13)
            .map(|chunk| Ok::<_, reqwest::Error>(Bytes::copy_from_slice(chunk)))
            .collect::<Vec<_>>();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let tracked = track_usage(stream::iter(chunks), move |usage| async move {
            sender.send(usage).unwrap();
        });
        futures_util::pin_mut!(tracked);
        while let Some(chunk) = tracked.next().await {
            chunk.unwrap();
        }
        assert_eq!(
            receiver.await.unwrap(),
            TokenUsage {
                input_tokens: 10,
                output_tokens: 6,
                input_tokens_reported: true,
                output_tokens_reported: true,
                cached_input_tokens: Some(0),
                cache_creation_input_tokens: None,
                reasoning_output_tokens: Some(3),
            }
        );
    }

    #[tokio::test]
    async fn does_not_report_tokens_when_mock_stream_omits_usage() {
        let input = b"data: {\"choices\":[{\"delta\":{\"content\":\"message-content-canary\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
        let chunks = input
            .chunks(21)
            .map(|chunk| Ok::<_, reqwest::Error>(Bytes::copy_from_slice(chunk)))
            .collect::<Vec<_>>();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let tracked = track_usage(stream::iter(chunks), move |usage| async move {
            sender.send(usage).unwrap();
        });
        futures_util::pin_mut!(tracked);
        while let Some(chunk) = tracked.next().await {
            chunk.unwrap();
        }

        assert!(receiver.await.is_err());
    }

    #[tokio::test]
    async fn marks_partial_usage_without_inventing_the_missing_counter() {
        let input = b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":11}}\n\ndata: [DONE]\n\n";
        let chunks = input
            .chunks(19)
            .map(|chunk| Ok::<_, reqwest::Error>(Bytes::copy_from_slice(chunk)))
            .collect::<Vec<_>>();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let tracked = track_usage(stream::iter(chunks), move |usage| async move {
            sender.send(usage).unwrap();
        });
        futures_util::pin_mut!(tracked);
        while let Some(chunk) = tracked.next().await {
            chunk.unwrap();
        }

        let usage = receiver.await.unwrap();
        assert_eq!(usage.input_tokens, 11);
        assert_eq!(usage.output_tokens, 0);
        assert!(usage.input_tokens_reported);
        assert!(!usage.output_tokens_reported);
    }

    #[tokio::test]
    async fn reports_received_usage_when_stream_is_dropped_before_eof() {
        let input = b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":17}}\n\n";
        let chunks = input
            .chunks(input.len())
            .map(|chunk| Ok::<_, reqwest::Error>(Bytes::copy_from_slice(chunk)))
            .collect::<Vec<_>>();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let mut tracked = Box::pin(track_usage(stream::iter(chunks), move |usage| async move {
            sender.send(usage).unwrap();
        }));

        assert!(tracked.next().await.unwrap().is_ok());
        drop(tracked);

        assert_eq!(
            receiver.await.unwrap(),
            TokenUsage {
                input_tokens: 17,
                output_tokens: 0,
                input_tokens_reported: true,
                output_tokens_reported: false,
                cached_input_tokens: None,
                cache_creation_input_tokens: None,
                reasoning_output_tokens: None,
            }
        );
    }

    #[test]
    fn openai_stream_becomes_legacy_text_chunks_and_usage() {
        let mut translator = SseTranslator::new(StreamMode::OpenAiToLegacy {
            model: "public-model".to_owned(),
        });
        let input = concat!(
            "data: {\"id\":\"chatcmpl-42\",\"created\":123,\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\"},\"finish_reason\":null}]}\r\n\r\n",
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"café\"},\"finish_reason\":null}]}\r\n\r\n",
            "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\r\n\r\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":3,\"total_tokens\":8}}\r\n\r\n"
        );
        let chunks = input.as_bytes().chunks(7).collect::<Vec<_>>();
        let output = drain(&mut translator, &chunks);
        assert_eq!(output.matches("data: [DONE]").count(), 1);
        let chunks = output
            .split("\n\n")
            .filter_map(|frame| frame.strip_prefix("data: "))
            .filter(|data| *data != "[DONE]")
            .map(|data| serde_json::from_str::<Value>(data).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(chunks[0]["object"], "text_completion.chunk");
        assert_eq!(chunks[0]["id"], "cmpl-42");
        assert_eq!(chunks[0]["created"], 123);
        assert_eq!(chunks[0]["model"], "public-model");
        assert_eq!(chunks[0]["choices"][0]["text"], "café");
        assert_eq!(chunks[0]["choices"][0]["finish_reason"], Value::Null);
        assert_eq!(chunks[1]["choices"][0]["finish_reason"], "stop");
        assert_eq!(chunks[2]["choices"], json!([]));
        assert_eq!(chunks[2]["usage"]["total_tokens"], 8);
    }

    #[test]
    fn legacy_stream_reports_tool_calls_without_presenting_them_as_text() {
        let mut translator = SseTranslator::new(StreamMode::OpenAiToLegacy {
            model: "public-model".to_owned(),
        });
        let input = b"data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"id\":\"call-1\",\"function\":{\"name\":\"lookup\",\"arguments\":\"secret-args\"}}]},\"finish_reason\":null}]}\n\n";
        let output = drain(&mut translator, &[input]);
        assert!(output.contains("unsupported_response_error"));
        assert!(output.contains("Tool-call responses cannot be represented"));
        assert!(!output.contains("secret-args"));
        assert_eq!(output.matches("data: [DONE]").count(), 1);
    }

    #[test]
    fn responses_json_reducer_extracts_completed_response_from_crlf_sse() {
        let expected = json!({
            "id":"resp_42",
            "object":"response",
            "status":"completed",
            "output":[{"type":"message","content":[{"type":"output_text","text":"hello"}]}]
        });
        let event = json!({"type":"response.completed","sequence_number":4,"response":expected});
        let input = format!(
            ": keepalive\r\n\r\nevent: response.created\r\ndata: {{\"type\":\"response.created\"}}\r\n\r\nevent: response.completed\r\ndata: {event}\r\n\r\n"
        );

        assert_eq!(responses_json_from_sse(input.as_bytes()).unwrap(), expected);
        let trailing = format!("event: response.completed\ndata: {event}");
        assert_eq!(
            responses_json_from_sse(trailing.as_bytes()).unwrap(),
            expected
        );
    }

    #[test]
    fn responses_json_reducer_rejects_error_and_malformed_events() {
        for input in [
            b"event: error\ndata: {\"type\":\"error\",\"error\":{\"message\":\"failed\"}}\n\n"
                .as_slice(),
            b"event: response.output_text.delta\ndata: {\n\n",
        ] {
            assert!(responses_json_from_sse(input).is_err());
        }
    }

    #[test]
    fn responses_json_reducer_requires_exactly_one_completed_response() {
        let completed = concat!(
            "event: response.completed\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"object\":\"response\",\"status\":\"completed\",\"output\":[]}}\n\n"
        );
        assert!(responses_json_from_sse(b"data: [DONE]\n\n").is_err());
        assert!(responses_json_from_sse(completed.as_bytes()).is_ok());
        let duplicate = format!("{completed}{completed}");
        assert!(responses_json_from_sse(duplicate.as_bytes()).is_err());
        let failed_status = completed.replace("\"completed\"", "\"failed\"");
        assert!(responses_json_from_sse(failed_status.as_bytes()).is_err());
    }

    #[test]
    fn chat_json_reducer_aggregates_crlf_fragments_and_usage() {
        let events = [
            json!({"id":"chatcmpl-1","created":42,"model":"upstream","choices":[{"index":0,"delta":{"role":"assistant","reasoning_content":"plan "},"finish_reason":null}]}),
            json!({"choices":[{"index":0,"delta":{"content":"hello ","tool_calls":[{"index":0,"id":"call_weather","type":"function","function":{"name":"look","arguments":"{\"city\":"}}]},"finish_reason":null}]}),
            json!({"choices":[{"index":0,"delta":{"content":"world","reasoning_details":[{"text":"done"}],"tool_calls":[{"index":0,"id":"call_weather","function":{"name":"up","arguments":"\"Paris\"}"}}]},"finish_reason":null}]}),
            json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}),
            json!({"choices":[],"usage":{"prompt_tokens":11,"completion_tokens":4,"total_tokens":15}}),
        ];
        let mut input = String::from(": keepalive\r\n\r\n");
        for event in events {
            input.push_str("data: ");
            input.push_str(&event.to_string());
            input.push_str("\r\n\r\n");
        }
        input.push_str("data: [DONE]");

        let response = chat_completion_json_from_sse(input.as_bytes(), "public-model").unwrap();
        assert_eq!(response["id"], "chatcmpl-1");
        assert_eq!(response["created"], 42);
        assert_eq!(response["model"], "upstream");
        assert_eq!(response["object"], "chat.completion");
        assert_eq!(response["choices"][0]["message"]["content"], "hello world");
        assert_eq!(
            response["choices"][0]["message"]["reasoning_content"],
            "plan done"
        );
        assert_eq!(
            response["choices"][0]["message"]["tool_calls"][0]["id"],
            "call_weather"
        );
        assert_eq!(
            response["choices"][0]["message"]["tool_calls"][0]["function"]["name"],
            "lookup"
        );
        assert_eq!(
            response["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"],
            "{\"city\":\"Paris\"}"
        );
        assert_eq!(response["choices"][0]["finish_reason"], "tool_calls");
        assert_eq!(response["usage"]["total_tokens"], 15);
    }

    #[test]
    fn chat_json_reducer_rejects_empty_malformed_and_error_streams() {
        for input in [
            b"data: [DONE]\n\n".as_slice(),
            b"data: {\n\n",
            b"event: error\ndata: {\"error\":{\"message\":\"failed\"}}\n\n",
        ] {
            assert!(chat_completion_json_from_sse(input, "model").is_err());
        }
    }

    #[test]
    fn chat_json_reducer_rejects_streams_over_the_aggregation_limit() {
        let input = vec![b'x'; MAX_CHAT_JSON_STREAM_BYTES + 1];
        assert!(chat_completion_json_from_sse(&input, "model").is_err());
    }

    #[test]
    fn responses_json_reducer_rejects_streams_over_the_aggregation_limit() {
        let input = vec![b'x'; MAX_RESPONSES_JSON_STREAM_BYTES + 1];
        assert!(responses_json_from_sse(&input).is_err());
    }

    #[tokio::test]
    async fn bounded_responses_relay_rejects_oversized_unterminated_sse_frame() {
        let chunks = vec![
            Ok::<_, io::Error>(Bytes::from_static(b"data: ")),
            Ok(Bytes::from_static(b"unterminated")),
        ];
        let mut relay = Box::pin(relay_responses_bounded(
            stream::iter(chunks),
            "public-model".to_owned(),
            8,
        ));

        let error = relay.next().await.unwrap().unwrap_err();
        assert!(error.to_string().contains("input limit"));
        assert!(relay.next().await.is_none());
    }
}

#[cfg(test)]
mod ollama_relay_tests {
    use super::*;

    fn openai_chunks(output: &[u8]) -> Vec<Value> {
        String::from_utf8(output.to_vec())
            .unwrap()
            .split("\n\n")
            .filter_map(|frame| frame.strip_prefix("data: "))
            .filter(|data| *data != "[DONE]")
            .map(|data| serde_json::from_str(data).unwrap())
            .collect()
    }

    #[tokio::test]
    async fn ollama_ndjson_fragments_and_terminal_record_map_to_openai_sse() {
        let input = b"{\"model\":\"qwen\",\"message\":{\"role\":\"assistant\",\"content\":\"hello \"},\"done\":false}\n{\"model\":\"qwen\",\"message\":{\"role\":\"assistant\",\"content\":\"world\"},\"done\":false}\n{\"model\":\"qwen\",\"done\":true,\"done_reason\":\"length\",\"prompt_eval_count\":12,\"prompt_eval_cached_count\":7,\"eval_count\":4}";
        let chunks = input
            .chunks(3)
            .map(|chunk| Ok::<_, reqwest::Error>(Bytes::copy_from_slice(chunk)))
            .collect::<Vec<_>>();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let mut relay = Box::pin(relay_ollama(
            stream::iter(chunks),
            "public-alias".to_owned(),
            move |terminal| async move { sender.send(terminal.unwrap()).unwrap() },
        ));
        let mut output = Vec::new();
        while let Some(chunk) = relay.next().await {
            output.extend_from_slice(&chunk.unwrap());
        }

        let text = String::from_utf8(output.clone()).unwrap();
        assert_eq!(text.matches("data: [DONE]").count(), 1);
        let events = openai_chunks(&output);
        assert_eq!(events[0]["model"], "public-alias");
        assert_eq!(events[0]["choices"][0]["delta"]["role"], "assistant");
        assert_eq!(events[1]["choices"][0]["delta"]["content"], "hello ");
        assert_eq!(events[2]["choices"][0]["delta"]["content"], "world");
        let terminal = events.last().unwrap();
        assert_eq!(terminal["choices"][0]["finish_reason"], "length");
        assert_eq!(terminal["choices"][0]["delta"], json!({}));
        assert_eq!(terminal["usage"]["prompt_tokens"], 12);
        assert_eq!(terminal["usage"]["completion_tokens"], 4);
        assert_eq!(terminal["usage"]["total_tokens"], 16);
        assert_eq!(
            terminal["usage"]["prompt_tokens_details"]["cached_tokens"],
            7
        );
        assert_eq!(
            receiver.await.unwrap(),
            TokenUsage {
                input_tokens: 12,
                output_tokens: 4,
                input_tokens_reported: true,
                output_tokens_reported: true,
                cached_input_tokens: Some(7),
                ..TokenUsage::default()
            }
        );
    }

    #[tokio::test]
    async fn ollama_ndjson_rejects_html_and_malformed_json_without_forwarding_them() {
        for input in [b"<html>proxy page</html>".as_slice(), b"{not-json"] {
            let chunks = vec![Ok::<_, reqwest::Error>(Bytes::copy_from_slice(input))];
            let mut relay = Box::pin(relay_ollama(
                stream::iter(chunks),
                "model".to_owned(),
                |_| async {},
            ));
            let error = relay.next().await.unwrap().unwrap_err();
            assert!(error.to_string().contains("malformed or non-JSON"));
            assert!(relay.next().await.is_none());
        }
    }

    #[tokio::test]
    async fn ollama_terminal_record_text_is_preserved_and_missing_usage_stays_unknown() {
        let input =
            b"{\"done\":true,\"message\":{\"role\":\"assistant\",\"content\":\"final text\"}}";
        let chunks = vec![Ok::<_, reqwest::Error>(Bytes::copy_from_slice(input))];
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let mut relay = Box::pin(relay_ollama(
            stream::iter(chunks),
            "model".to_owned(),
            move |terminal| async move { sender.send(terminal.unwrap()).unwrap() },
        ));
        let mut output = Vec::new();
        while let Some(chunk) = relay.next().await {
            output.extend_from_slice(&chunk.unwrap());
        }
        let events = openai_chunks(&output);
        assert_eq!(events[1]["choices"][0]["delta"]["content"], "final text");
        assert_eq!(
            events.last().unwrap()["choices"][0]["finish_reason"],
            "stop"
        );
        assert!(events.last().unwrap().get("usage").is_none());
        assert_eq!(
            receiver.await.unwrap(),
            TokenUsage {
                input_tokens_reported: false,
                output_tokens_reported: false,
                ..TokenUsage::default()
            }
        );
    }

    #[tokio::test]
    async fn ollama_tool_calls_stream_once_and_terminal_reason_is_tool_calls() {
        let input = concat!(
            r#"{"message":{"role":"assistant","content":"","tool_calls":[{"type":"function","function":{"index":0,"name":"lookup","arguments":{"city":"Paris"}}}]},"done":false}"#,
            "\n",
            r#"{"done":true,"done_reason":"stop","prompt_eval_count":8,"eval_count":2,"message":{"role":"assistant","content":"","tool_calls":[{"type":"function","function":{"index":0,"name":"lookup","arguments":{"city":"Paris"}}}]}}"#
        );
        let chunks = input
            .as_bytes()
            .chunks(7)
            .map(|chunk| Ok::<_, reqwest::Error>(Bytes::copy_from_slice(chunk)))
            .collect::<Vec<_>>();
        let mut relay = Box::pin(relay_ollama(
            stream::iter(chunks),
            "public-model".to_owned(),
            |_| async {},
        ));
        let mut output = Vec::new();
        while let Some(chunk) = relay.next().await {
            output.extend_from_slice(&chunk.unwrap());
        }

        let events = openai_chunks(&output);
        let tool_calls = events
            .iter()
            .filter_map(|event| event.pointer("/choices/0/delta/tool_calls"))
            .flat_map(|calls| calls.as_array().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(tool_calls.len(), 1);
        assert_eq!(tool_calls[0]["id"], "call_0");
        assert_eq!(tool_calls[0]["function"]["name"], "lookup");
        assert_eq!(
            tool_calls[0]["function"]["arguments"],
            "{\"city\":\"Paris\"}"
        );
        let terminal = events.last().unwrap();
        assert_eq!(terminal["choices"][0]["finish_reason"], "tool_calls");
        assert_eq!(terminal["usage"]["total_tokens"], 10);
        assert_eq!(
            String::from_utf8(output)
                .unwrap()
                .matches("data: [DONE]")
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn ollama_tool_call_stream_rejects_conflicts_duplicate_ids_and_limit_overflow() {
        let cases = [
            (
                concat!(
                    r#"{"done":false,"message":{"role":"assistant","tool_calls":[{"id":"call-a","type":"function","function":{"index":0,"name":"first","arguments":{}}}]}}"#,
                    "\n",
                    r#"{"done":false,"message":{"role":"assistant","tool_calls":[{"id":"call-b","type":"function","function":{"index":0,"name":"second","arguments":{}}}]}}"#
                ),
                8,
                "conflicting calls",
            ),
            (
                concat!(
                    r#"{"done":false,"message":{"role":"assistant","tool_calls":[{"id":"call-a","type":"function","function":{"index":0,"name":"same","arguments":{}}}]}}"#,
                    "\n",
                    r#"{"done":false,"message":{"role":"assistant","tool_calls":[{"id":"call-b","type":"function","function":{"index":0,"name":"same","arguments":{}}}]}}"#
                ),
                8,
                "conflicting calls",
            ),
            (
                concat!(
                    r#"{"done":false,"message":{"role":"assistant","tool_calls":[{"id":"call-same","type":"function","function":{"index":0,"name":"first","arguments":{}}}]}}"#,
                    "\n",
                    r#"{"done":false,"message":{"role":"assistant","tool_calls":[{"id":"call-same","type":"function","function":{"index":1,"name":"second","arguments":{}}}]}}"#
                ),
                8,
                "duplicate tool call ID",
            ),
            (
                concat!(
                    r#"{"done":false,"message":{"role":"assistant","tool_calls":[{"id":"call-a","type":"function","function":{"index":0,"name":"first","arguments":{}}}]}}"#,
                    "\n",
                    r#"{"done":false,"message":{"role":"assistant","tool_calls":[{"id":"call-b","type":"function","function":{"index":1,"name":"second","arguments":{}}}]}}"#
                ),
                1,
                "more tool calls",
            ),
            (
                r#"{"done":false,"message":{"role":"assistant","tool_calls":[{"id":"call-a","type":"function","function":{"index":1,"name":"first","arguments":{}}}]}}"#,
                1,
                "index is outside the request limit",
            ),
        ];
        for (input, max_tool_calls, expected) in cases {
            let chunks = vec![Ok::<_, reqwest::Error>(Bytes::copy_from_slice(
                input.as_bytes(),
            ))];
            let mut relay = Box::pin(relay_ollama_with_tool_limit(
                stream::iter(chunks),
                "model".to_owned(),
                max_tool_calls,
                |_| async {},
            ));
            let mut error = None;
            while let Some(item) = relay.next().await {
                if let Err(problem) = item {
                    error = Some(problem);
                    break;
                }
            }
            assert!(error.unwrap().to_string().contains(expected));
        }
    }
    #[tokio::test]
    async fn ollama_ndjson_rejects_malformed_usage_and_finish_reasons() {
        for input in [
            b"{\"done\":true,\"prompt_eval_count\":\"2\"}".as_slice(),
            b"{\"done\":true,\"eval_count\":-1}".as_slice(),
            b"{\"done\":true,\"prompt_eval_count\":2,\"prompt_eval_cached_count\":3}".as_slice(),
            b"{\"done\":true,\"prompt_eval_cached_count\":\"2\"}".as_slice(),
            b"{\"done\":true,\"done_reason\":7}".as_slice(),
            b"{\"done\":true,\"done_reason\":\"tool_calls\"}".as_slice(),
            b"{\"done\":true,\"done_reason\":\"unknown\"}".as_slice(),
        ] {
            let chunks = vec![Ok::<_, reqwest::Error>(Bytes::copy_from_slice(input))];
            let mut relay = Box::pin(relay_ollama(
                stream::iter(chunks),
                "model".to_owned(),
                |_| async {},
            ));
            let error = relay.next().await.unwrap().unwrap_err();
            assert!(!error.to_string().contains("[DONE]"));
            assert!(relay.next().await.is_none());
        }
    }

    #[tokio::test]
    async fn ollama_ndjson_requires_done_true_before_emitting_done_sentinel() {
        let input =
            b"{\"message\":{\"role\":\"assistant\",\"content\":\"partial\"},\"done\":false}";
        let chunks = vec![Ok::<_, reqwest::Error>(Bytes::copy_from_slice(input))];
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let mut relay = Box::pin(relay_ollama(
            stream::iter(chunks),
            "model".to_owned(),
            move |terminal| async move { sender.send(terminal).unwrap() },
        ));
        let mut output = Vec::new();
        let mut error = None;
        while let Some(item) = relay.next().await {
            match item {
                Ok(chunk) => output.extend_from_slice(&chunk),
                Err(problem) => error = Some(problem),
            }
        }
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains("partial"));
        assert!(!text.contains("data: [DONE]"));
        assert!(
            error
                .unwrap()
                .to_string()
                .contains("before a done=true record")
        );
        assert!(receiver.await.unwrap().is_err());
    }

    #[tokio::test]
    async fn ollama_ndjson_enforces_the_per_record_size_limit() {
        let input = vec![b'x'; MAX_OLLAMA_NDJSON_LINE_BYTES + 1];
        let chunks = vec![Ok::<_, reqwest::Error>(Bytes::from(input))];
        let mut relay = Box::pin(relay_ollama(
            stream::iter(chunks),
            "model".to_owned(),
            |_| async {},
        ));
        let error = relay.next().await.unwrap().unwrap_err();
        assert!(error.to_string().contains("1 MiB line limit"));
        assert!(relay.next().await.is_none());
    }
}
