//! Clean-room prompt-style selection and bounded OpenAI Chat message injection.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const FIELD: &str = "d_router_prompt_style";
const MARKER: &str = "D-ROUTER-PROMPT-STYLE";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptStyle {
    Off,
    Concise,
    Caveman,
    PonytailLite,
    PonytailFull,
    PonytailUltra,
}

impl PromptStyle {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value.trim() {
            "off" => Ok(Self::Off),
            "concise" => Ok(Self::Concise),
            "caveman" => Ok(Self::Caveman),
            "ponytail_lite" => Ok(Self::PonytailLite),
            "ponytail_full" => Ok(Self::PonytailFull),
            "ponytail_ultra" => Ok(Self::PonytailUltra),
            other => Err(format!("unknown prompt style: {other}")),
        }
    }

    pub const fn key(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Concise => "concise",
            Self::Caveman => "caveman",
            Self::PonytailLite => "ponytail_lite",
            Self::PonytailFull => "ponytail_full",
            Self::PonytailUltra => "ponytail_ultra",
        }
    }

    pub const fn instruction(self) -> &'static str {
        match self {
            Self::Off => "",
            Self::Concise => concat!(
                "D-ROUTER-PROMPT-STYLE: concise\n",
                "Answer directly. Keep explanations short, preserve required detail, and avoid repetition."
            ),
            Self::Caveman => concat!(
                "D-ROUTER-PROMPT-STYLE: caveman\n",
                "Use plain words. Short sentences. One idea at a time. Explain only what helps."
            ),
            Self::PonytailLite => concat!(
                "D-ROUTER-PROMPT-STYLE: ponytail_lite\n",
                "Be clear and efficient. Lead with the useful answer, then add only necessary context."
            ),
            Self::PonytailFull => concat!(
                "D-ROUTER-PROMPT-STYLE: ponytail_full\n",
                "Be clear, structured, and practical. State assumptions, preserve important nuance, and avoid filler."
            ),
            Self::PonytailUltra => concat!(
                "D-ROUTER-PROMPT-STYLE: ponytail_ultra\n",
                "Be maximally precise and well organized. Cover important edge cases and trade-offs, but do not pad the answer."
            ),
        }
    }
}

/// Returns the stable, JSON-serializable public style catalog.
pub fn catalog() -> Value {
    let styles = [
        PromptStyle::Off,
        PromptStyle::Concise,
        PromptStyle::Caveman,
        PromptStyle::PonytailLite,
        PromptStyle::PonytailFull,
        PromptStyle::PonytailUltra,
    ];
    json!({
        "styles": styles.into_iter().map(|style| json!({
            "key": style.key(),
            "instruction": style.instruction(),
        })).collect::<Vec<_>>()
    })
}

pub fn resolve_request_style(
    body: &mut Value,
    header: Option<&str>,
) -> Result<PromptStyle, String> {
    let body_value = body
        .as_object_mut()
        .ok_or_else(|| "request body must be a JSON object".to_owned())?
        .remove(FIELD);

    let body_style = match body_value {
        None => None,
        Some(Value::String(value)) => Some(PromptStyle::parse(&value)?),
        Some(value) => {
            return Err(format!(
                "{FIELD} must be a string, got {}",
                json_type(&value)
            ));
        }
    };

    match header {
        Some(value) => PromptStyle::parse(value),
        None => Ok(body_style.unwrap_or(PromptStyle::Off)),
    }
}

pub fn apply_prompt_style(body: &mut Value, style: PromptStyle) -> Result<bool, String> {
    if style == PromptStyle::Off {
        return Ok(false);
    }
    let messages = body
        .as_object_mut()
        .ok_or_else(|| "request body must be a JSON object".to_owned())?
        .get_mut("messages")
        .ok_or_else(|| "messages must be a non-empty array".to_owned())?
        .as_array_mut()
        .ok_or_else(|| "messages must be a non-empty array".to_owned())?;
    if messages.is_empty() {
        return Err("messages must be a non-empty array".to_owned());
    }
    if messages.iter().any(contains_marker) {
        return Ok(false);
    }

    let instruction = style.instruction();
    debug_assert!(instruction.len() <= 2048);
    if let Some(system) = messages.iter_mut().find(|message| {
        message
            .get("role")
            .and_then(Value::as_str)
            .is_some_and(|role| role == "system")
    }) {
        let content = system
            .get_mut("content")
            .ok_or_else(|| "system message content must be a string or array".to_owned())?;
        match content {
            Value::String(text) => {
                text.push('\n');
                text.push_str(instruction);
            }
            Value::Array(parts) => parts.push(json!({"type": "text", "text": instruction})),
            _ => return Err("system message content must be a string or array".to_owned()),
        }
    } else {
        messages.insert(
            0,
            json!({
                "role": "system",
                "content": instruction,
            }),
        );
    }
    Ok(true)
}

fn json_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn contains_marker(value: &Value) -> bool {
    match value {
        Value::String(text) => text.contains(MARKER),
        Value::Array(values) => values.iter().any(contains_marker),
        Value::Object(values) => values.values().any(contains_marker),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_mode_has_round_trip_key_and_bounded_instruction() {
        let styles = [
            PromptStyle::Off,
            PromptStyle::Concise,
            PromptStyle::Caveman,
            PromptStyle::PonytailLite,
            PromptStyle::PonytailFull,
            PromptStyle::PonytailUltra,
        ];
        for style in styles {
            assert_eq!(PromptStyle::parse(style.key()).unwrap(), style);
            assert!(style.instruction().len() <= 2048);
        }
        assert_eq!(catalog()["styles"].as_array().unwrap().len(), 6);
    }

    #[test]
    fn off_is_identity() {
        let mut body = json!({"messages": [], "extra": {"x": 1}});
        let before = body.clone();
        assert!(!apply_prompt_style(&mut body, PromptStyle::Off).unwrap());
        assert_eq!(body, before);
    }

    #[test]
    fn header_wins_and_request_field_is_removed() {
        let mut body = json!({"d_router_prompt_style": "caveman", "messages": []});
        assert_eq!(
            resolve_request_style(&mut body, Some("concise")).unwrap(),
            PromptStyle::Concise
        );
        assert!(body.get(FIELD).is_none());
    }

    #[test]
    fn bad_types_and_unknown_styles_fail() {
        let mut body = json!({FIELD: 3});
        assert!(resolve_request_style(&mut body, None).is_err());
        let mut body = json!({FIELD: "unknown"});
        assert!(resolve_request_style(&mut body, None).is_err());
        let mut body = json!({"messages": []});
        assert!(resolve_request_style(&mut body, Some("unknown")).is_err());
    }

    #[test]
    fn existing_system_string_is_appended() {
        let mut body = json!({"messages": [
            {"role":"user","content":"keep"},
            {"role":"system","content":"base","name":"n"}
        ], "x": true});
        assert!(apply_prompt_style(&mut body, PromptStyle::Caveman).unwrap());
        assert_eq!(body["messages"][0]["content"], "keep");
        assert!(
            body["messages"][1]["content"]
                .as_str()
                .unwrap()
                .contains(MARKER)
        );
        assert_eq!(body["x"], true);
    }

    #[test]
    fn no_system_inserts_one_at_start() {
        let mut body = json!({"messages": [{"role":"user","content":"u"}]});
        apply_prompt_style(&mut body, PromptStyle::PonytailLite).unwrap();
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][1]["role"], "user");
    }

    #[test]
    fn array_system_and_other_roles_are_preserved() {
        let mut body = json!({"messages": [
            {"role":"developer","content":"dev","k":1},
            {"role":"system","content":[{"type":"text","text":"old"}]},
            {"role":"tool","content":"tool"},
            {"role":"user","content":"user"}
        ]});
        let before = body["messages"][0].clone();
        apply_prompt_style(&mut body, PromptStyle::PonytailFull).unwrap();
        assert_eq!(body["messages"][0], before);
        assert_eq!(body["messages"][2]["role"], "tool");
        assert_eq!(body["messages"][3]["role"], "user");
        assert_eq!(body["messages"][1]["content"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn idempotent_and_empty_messages_error() {
        let mut body = json!({"messages": [{"role":"user","content":"u"}]});
        assert!(apply_prompt_style(&mut body, PromptStyle::PonytailUltra).unwrap());
        let once = body.clone();
        assert!(!apply_prompt_style(&mut body, PromptStyle::PonytailUltra).unwrap());
        assert_eq!(body, once);
        let mut empty = json!({"messages": []});
        assert!(apply_prompt_style(&mut empty, PromptStyle::Concise).is_err());
    }
}
