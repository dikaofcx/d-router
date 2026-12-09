use jsonschema::{PatternOptions, Validator};
use serde_json::Value;

const MAX_SCHEMA_BYTES: usize = 256 * 1024;
const MAX_REGEX_BYTES: usize = 1024 * 1024;

pub fn compile_schema(schema: &Value) -> Result<Validator, &'static str> {
    let encoded_len = serde_json::to_vec(schema)
        .map_err(|_| "Invalid JSON Schema")?
        .len();
    if encoded_len > MAX_SCHEMA_BYTES {
        return Err("JSON Schema exceeds the 256 KiB limit");
    }
    reject_remote_references(schema)?;
    jsonschema::options()
        .with_pattern_options(
            PatternOptions::regex()
                .size_limit(MAX_REGEX_BYTES)
                .dfa_size_limit(MAX_REGEX_BYTES),
        )
        .build(schema)
        .map_err(|_| "Invalid JSON Schema")
}

pub fn validate_json_output(validator: &Validator, output: &str) -> Result<(), &'static str> {
    let instance: Value =
        serde_json::from_str(output).map_err(|_| "Provider output was not valid JSON")?;
    if validator.is_valid(&instance) {
        Ok(())
    } else {
        Err("Provider output did not match the requested JSON Schema")
    }
}

fn reject_remote_references(value: &Value) -> Result<(), &'static str> {
    match value {
        Value::Object(object) => {
            for (key, value) in object {
                if matches!(key.as_str(), "$ref" | "$dynamicRef" | "$recursiveRef")
                    && value
                        .as_str()
                        .is_some_and(|reference| !reference.starts_with('#'))
                {
                    return Err("Remote JSON Schema references are not supported");
                }
                reject_remote_references(value)?;
            }
            Ok(())
        }
        Value::Array(items) => {
            for item in items {
                reject_remote_references(item)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn contact_schema() -> Value {
        json!({
            "type":"object",
            "properties":{"name":{"type":"string"}},
            "required":["name"],
            "additionalProperties":false
        })
    }

    #[test]
    fn validates_structured_json_output_against_schema() {
        let validator = compile_schema(&contact_schema()).unwrap();
        assert!(validate_json_output(&validator, r#"{"name":"Dika"}"#).is_ok());
        assert_eq!(
            validate_json_output(&validator, r#"{"name":42}"#),
            Err("Provider output did not match the requested JSON Schema")
        );
        assert_eq!(
            validate_json_output(&validator, r#"{"name":"Dika","extra":true}"#),
            Err("Provider output did not match the requested JSON Schema")
        );
        assert_eq!(
            validate_json_output(&validator, "not JSON"),
            Err("Provider output was not valid JSON")
        );
    }

    #[test]
    fn rejects_invalid_remote_oversized_and_unsupported_schemas() {
        assert!(matches!(
            compile_schema(&json!({"type":"not-a-json-type"})),
            Err("Invalid JSON Schema")
        ));
        assert!(matches!(
            compile_schema(&json!({"$ref":"https://example.test/schema.json"})),
            Err("Remote JSON Schema references are not supported")
        ));
        assert!(matches!(
            compile_schema(&json!({"type":"string","pattern":"(?<=prefix)suffix"})),
            Err("Invalid JSON Schema")
        ));
        assert!(matches!(
            compile_schema(&Value::String("x".repeat(MAX_SCHEMA_BYTES + 1))),
            Err("JSON Schema exceeds the 256 KiB limit")
        ));
        assert!(
            compile_schema(&json!({
                "$defs":{"name":{"type":"string"}},
                "$ref":"#/$defs/name"
            }))
            .is_ok()
        );
    }
}
