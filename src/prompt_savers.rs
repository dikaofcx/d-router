use crate::config::PonytailMode;
use serde_json::{Value, json};

pub const CAVEMAN_INSTRUCTION: &str = "Answer like a terse caveman engineer: short broken sentences, drop articles and pleasantries, keep every technical fact, code block, file path, number, command, error message, and safety warning exact. Never omit a required step or caveat. Code and commands stay in normal syntax.";

const PONYTAIL_LITE: &str = "Bias toward the laziest working solution: build exactly what was asked, name any lazier alternative when one exists, and skip unrequested abstractions.";

const PONYTAIL_FULL: &str = "Before writing code, climb the YAGNI ladder: use the standard library first, then platform features, then existing dependencies, then a one-liner, then the smallest implementation. Never add unrequested abstractions, scaffolding, or configuration. Keep input validation, error handling that prevents data loss, security, accessibility, and anything explicitly requested.";

const PONYTAIL_ULTRA: &str = "Be a YAGNI extremist: delete before adding, ship the shortest working diff (often a one-liner), and challenge any requirement that does not earn its code in the same response. Never remove input validation, error handling that prevents data loss, security, accessibility, or anything explicitly requested.";

pub fn ponytail_instruction(mode: PonytailMode) -> Option<&'static str> {
    match mode {
        PonytailMode::Off => None,
        PonytailMode::Lite => Some(PONYTAIL_LITE),
        PonytailMode::Full => Some(PONYTAIL_FULL),
        PonytailMode::Ultra => Some(PONYTAIL_ULTRA),
    }
}

/// Builds the combined system instruction for the enabled prompt savers.
pub fn system_instruction(caveman: bool, ponytail: PonytailMode) -> Option<String> {
    let mut parts = Vec::new();
    if caveman {
        parts.push(CAVEMAN_INSTRUCTION);
    }
    if let Some(instruction) = ponytail_instruction(ponytail) {
        parts.push(instruction);
    }
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

/// Appends the instruction to an existing system message or inserts one.
/// Returns whether the request body changed.
pub fn inject(body: &mut Value, caveman: bool, ponytail: PonytailMode) -> bool {
    let Some(instruction) = system_instruction(caveman, ponytail) else {
        return false;
    };
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return false;
    };
    if let Some(system) = messages
        .iter_mut()
        .find(|message| message.get("role").and_then(Value::as_str) == Some("system"))
    {
        match system.get_mut("content") {
            Some(Value::String(content)) => {
                if content.contains(instruction.as_str()) {
                    return false;
                }
                if content.trim().is_empty() {
                    *content = instruction;
                } else {
                    content.push_str("\n\n");
                    content.push_str(&instruction);
                }
                return true;
            }
            Some(Value::Array(parts)) => {
                if parts.iter().any(|part| {
                    part.get("text")
                        .and_then(Value::as_str)
                        .is_some_and(|text| text.contains(instruction.as_str()))
                }) {
                    return false;
                }
                parts.push(json!({"type": "text", "text": instruction}));
                return true;
            }
            _ => {
                system["content"] = Value::String(instruction);
                return true;
            }
        }
    }
    messages.insert(
        0,
        json!({
            "role": "system",
            "content": instruction,
        }),
    );
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_instruction_when_all_savers_are_off() {
        assert_eq!(system_instruction(false, PonytailMode::Off), None);
        let mut body = json!({"messages":[{"role":"user","content":"hi"}]});
        assert!(!inject(&mut body, false, PonytailMode::Off));
        assert_eq!(body["messages"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn inserts_a_system_message_before_the_first_user_turn() {
        let mut body = json!({"messages":[{"role":"user","content":"hi"}]});
        assert!(inject(&mut body, true, PonytailMode::Off));
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages[0]["role"], "system");
        assert!(messages[0]["content"].as_str().unwrap().contains("caveman"));
        assert_eq!(messages[1]["role"], "user");
    }

    #[test]
    fn appends_to_existing_string_system_content_without_dropping_it() {
        let mut body = json!({"messages":[
            {"role":"system","content":"You are a build assistant."},
            {"role":"user","content":"hi"}
        ]});
        assert!(inject(&mut body, false, PonytailMode::Lite));
        let content = body["messages"][0]["content"].as_str().unwrap();
        assert!(content.starts_with("You are a build assistant."));
        assert!(content.contains("laziest working solution"));
        assert_eq!(body["messages"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn appends_a_text_part_to_array_system_content() {
        let mut body = json!({"messages":[
            {"role":"system","content":[{"type":"text","text":"Base rules."}]},
            {"role":"user","content":"hi"}
        ]});
        assert!(inject(&mut body, false, PonytailMode::Ultra));
        let parts = body["messages"][0]["content"].as_array().unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0]["text"], "Base rules.");
        assert!(
            parts[1]["text"]
                .as_str()
                .unwrap()
                .contains("YAGNI extremist")
        );
    }

    #[test]
    fn combines_caveman_and_ponytail_and_is_idempotent() {
        let mut body = json!({"messages":[{"role":"user","content":"hi"}]});
        assert!(inject(&mut body, true, PonytailMode::Full));
        assert!(!inject(&mut body, true, PonytailMode::Full));
        let content = body["messages"][0]["content"].as_str().unwrap();
        assert!(content.contains("caveman"));
        assert!(content.contains("YAGNI ladder"));
        assert_eq!(body["messages"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn leaves_bodies_without_a_messages_array_alone() {
        let mut body = json!({"input":"hello"});
        let before = body.clone();
        assert!(!inject(&mut body, true, PonytailMode::Full));
        assert_eq!(body, before);
    }
}
