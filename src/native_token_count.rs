//! Bounded local estimate for Anthropic Messages input-token counts.
//!
//! This intentionally mirrors the lightweight character heuristic used by
//! 9router; it is not a model tokenizer and must not be used for billing.

use serde_json::Value;

const MAX_MESSAGES: usize = 100_000;
const MAX_VISITED_VALUES: usize = 500_000;
const MAX_NESTING_DEPTH: usize = 64;
const MAX_UTF16_UNITS: u64 = 2_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EstimateError {
    TooManyMessages,
    TooManyValues,
    TooDeep,
    TooManyCharacters,
}

impl EstimateError {
    pub fn message(self) -> &'static str {
        match self {
            Self::TooManyMessages => "Request contains more than 100000 messages",
            Self::TooManyValues => "Request is too structurally complex to estimate safely",
            Self::TooDeep => "Request nesting is too deep to estimate safely",
            Self::TooManyCharacters => "Request text is too large to estimate safely",
        }
    }
}

/// Estimate Anthropic input tokens using `ceil(counted UTF-16 units / 4)`.
///
/// The fields and content-block rules match the upstream lightweight heuristic:
/// `system` and `tools` are counted recursively; message roles are ignored;
/// known content blocks count only their relevant payload fields. The model is
/// intentionally not used for tokenization, and no provider is contacted.
pub fn estimate_anthropic_input_tokens(body: &Value) -> Result<u64, EstimateError> {
    let mut counter = Counter::default();

    if let Some(system) = body.get("system") {
        counter.value(system, 0)?;
    }
    if let Some(tools) = body.get("tools") {
        counter.value(tools, 0)?;
    }

    if let Some(messages) = body.get("messages").and_then(Value::as_array) {
        if messages.len() > MAX_MESSAGES {
            return Err(EstimateError::TooManyMessages);
        }
        for message in messages {
            let Some(message_object) = message.as_object() else {
                continue;
            };
            counter.visit(0)?;
            let Some(content) = message_object.get("content") else {
                continue;
            };
            match content {
                Value::String(text) => counter.string(text, 1)?,
                Value::Array(blocks) => {
                    for block in blocks {
                        counter.content_block(block, 1)?;
                    }
                }
                value => counter.value(value, 1)?,
            }
        }
    }

    Ok(counter.utf16_units.div_ceil(4))
}

#[derive(Default)]
struct Counter {
    visited_values: usize,
    utf16_units: u64,
}

impl Counter {
    fn visit(&mut self, depth: usize) -> Result<(), EstimateError> {
        if depth > MAX_NESTING_DEPTH {
            return Err(EstimateError::TooDeep);
        }
        self.visited_values = self.visited_values.saturating_add(1);
        if self.visited_values > MAX_VISITED_VALUES {
            return Err(EstimateError::TooManyValues);
        }
        Ok(())
    }

    fn add_text(&mut self, text: &str) -> Result<(), EstimateError> {
        let units = u64::try_from(text.encode_utf16().count())
            .map_err(|_| EstimateError::TooManyCharacters)?;
        if units > MAX_UTF16_UNITS.saturating_sub(self.utf16_units) {
            return Err(EstimateError::TooManyCharacters);
        }
        self.utf16_units += units;
        Ok(())
    }

    fn string(&mut self, text: &str, depth: usize) -> Result<(), EstimateError> {
        self.visit(depth)?;
        self.add_text(text)
    }

    fn value(&mut self, value: &Value, depth: usize) -> Result<(), EstimateError> {
        if value.is_null() {
            return Ok(());
        }
        self.visit(depth)?;
        self.value_contents(value, depth)
    }

    fn value_contents(&mut self, value: &Value, depth: usize) -> Result<(), EstimateError> {
        match value {
            Value::Null => Ok(()),
            Value::Bool(value) => self.add_text(if *value { "true" } else { "false" }),
            Value::Number(value) => self.add_text(&value.to_string()),
            Value::String(value) => self.add_text(value),
            Value::Array(values) => {
                for value in values {
                    self.value(value, depth + 1)?;
                }
                Ok(())
            }
            Value::Object(values) => {
                for (key, value) in values {
                    self.add_text(key)?;
                    self.value(value, depth + 1)?;
                }
                Ok(())
            }
        }
    }

    fn content_block(&mut self, block: &Value, depth: usize) -> Result<(), EstimateError> {
        if block.is_null() {
            return Ok(());
        }
        if let Some(text) = block.as_str() {
            return self.string(text, depth);
        }
        let Some(object) = block.as_object() else {
            return self.value(block, depth);
        };

        match object.get("type").and_then(Value::as_str) {
            Some("text") => {
                self.visit(depth)?;
                self.optional_value(object.get("text"), depth + 1)
            }
            Some("tool_use") => {
                self.visit(depth)?;
                self.optional_value(object.get("name"), depth + 1)?;
                self.optional_value(object.get("input"), depth + 1)
            }
            Some("tool_result") => {
                self.visit(depth)?;
                self.optional_value(object.get("content"), depth + 1)
            }
            Some("thinking") => {
                self.visit(depth)?;
                self.optional_value(object.get("thinking"), depth + 1)
            }
            _ => self.value(block, depth),
        }
    }

    fn optional_value(&mut self, value: Option<&Value>, depth: usize) -> Result<(), EstimateError> {
        if let Some(value) = value {
            self.value(value, depth)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{EstimateError, estimate_anthropic_input_tokens};
    use serde_json::json;

    #[test]
    fn counts_system_tools_and_anthropic_content_blocks() {
        let body = json!({
            "model": "claude-example",
            "system": "S",
            "tools": [{"name": "xy"}],
            "messages": [{
                "role": "user",
                "content": [
                    {"type": "text", "text": "Hi", "cache_control": {"type": "ephemeral"}},
                    {"type": "tool_use", "name": "go", "input": {"n": 1}, "id": "ignored"},
                    {"type": "tool_result", "content": "r", "is_error": true},
                    {"type": "thinking", "thinking": "think", "signature": "ignored"},
                    {"type": "custom", "x": true}
                ]
            }]
        });

        // 1 system + 6 tool name/key units + 2 text + 4 tool-use + 1 tool-result
        // + 5 thinking + 15 unknown-block units = 34 UTF-16 units, rounded up.
        assert_eq!(estimate_anthropic_input_tokens(&body), Ok(9));
    }

    #[test]
    fn uses_utf16_units_and_rounds_up_for_non_ascii_text() {
        let body = json!({"messages": [{"content": "😀😀😀😀😀"}]});
        assert_eq!(estimate_anthropic_input_tokens(&body), Ok(3));
    }

    #[test]
    fn ignores_message_role_and_non_array_messages_like_upstream() {
        let body = json!({
            "messages": [
                {"role": "user", "content": "abc"},
                {"role": "assistant"},
                "ignored"
            ]
        });
        assert_eq!(estimate_anthropic_input_tokens(&body), Ok(1));
        assert_eq!(
            estimate_anthropic_input_tokens(&json!({"messages": "bad"})),
            Ok(0)
        );
    }

    #[test]
    fn rejects_inputs_that_exceed_safe_message_value_or_depth_bounds() {
        let too_many_messages = json!({"messages": vec![json!({"content": ""}); 100_001]});
        assert_eq!(
            estimate_anthropic_input_tokens(&too_many_messages),
            Err(EstimateError::TooManyMessages)
        );

        let too_many_characters = json!({"system": "x".repeat(2_000_001)});
        assert_eq!(
            estimate_anthropic_input_tokens(&too_many_characters),
            Err(EstimateError::TooManyCharacters)
        );

        let too_many_values = json!({"system": vec![0; 500_001]});
        assert_eq!(
            estimate_anthropic_input_tokens(&too_many_values),
            Err(EstimateError::TooManyValues)
        );

        let mut nested = json!("leaf");
        for _ in 0..66 {
            nested = json!([nested]);
        }
        assert_eq!(
            estimate_anthropic_input_tokens(&json!({"system": nested})),
            Err(EstimateError::TooDeep)
        );
    }
}
