use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

pub const MAX_INLINE_IMAGE_BYTES: usize = 1024 * 1024;
const MAX_INLINE_IMAGES_PER_REQUEST: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InlineImage {
    pub(crate) media_type: &'static str,
    pub(crate) data: String,
}

impl InlineImage {
    pub(crate) fn data_url(&self) -> String {
        format!("data:{};base64,{}", self.media_type, self.data)
    }

    pub(crate) fn openai_part(&self) -> Value {
        json!({"type":"image_url","image_url":{"url":self.data_url()}})
    }

    pub(crate) fn anthropic_block(&self) -> Value {
        json!({
            "type":"image",
            "source":{"type":"base64","media_type":self.media_type,"data":self.data}
        })
    }
}

pub(crate) fn parse_data_url(raw: &str) -> Result<InlineImage, &'static str> {
    let (metadata, encoded) = raw
        .trim()
        .strip_prefix("data:")
        .and_then(|value| value.split_once(','))
        .ok_or("Images must use an inline base64 data URL")?;
    let (media_type, encoding) = metadata
        .split_once(';')
        .ok_or("Images must use an inline base64 data URL")?;
    if encoding != "base64" {
        return Err("Images must use an inline base64 data URL");
    }
    let media_type = match media_type.to_ascii_lowercase().as_str() {
        "image/jpeg" => "image/jpeg",
        "image/png" => "image/png",
        "image/gif" => "image/gif",
        "image/webp" => "image/webp",
        _ => return Err("Supported inline image types are JPEG, PNG, GIF, and WebP"),
    };
    let max_encoded_len = MAX_INLINE_IMAGE_BYTES.div_ceil(3) * 4;
    if encoded.is_empty() || encoded.len() > max_encoded_len {
        return Err("Inline image is empty or exceeds the 1 MiB decoded limit");
    }
    let decoded = STANDARD
        .decode(encoded)
        .map_err(|_| "Inline image data is not valid base64")?;
    if decoded.is_empty() || decoded.len() > MAX_INLINE_IMAGE_BYTES {
        return Err("Inline image is empty or exceeds the 1 MiB decoded limit");
    }
    if !signature_matches(media_type, &decoded) {
        return Err("Inline image bytes do not match the declared image type");
    }
    Ok(InlineImage {
        media_type,
        data: STANDARD.encode(decoded),
    })
}

pub(crate) fn anthropic_source_to_openai_part(source: &Value) -> Result<Value, &'static str> {
    if source.get("type").and_then(Value::as_str) != Some("base64") {
        return Err("Only inline base64 Anthropic image sources are supported");
    }
    let media_type = source
        .get("media_type")
        .and_then(Value::as_str)
        .ok_or("Anthropic image source requires media_type")?;
    let data = source
        .get("data")
        .and_then(Value::as_str)
        .ok_or("Anthropic image source requires base64 data")?;
    parse_data_url(&format!("data:{media_type};base64,{data}")).map(|image| image.openai_part())
}

pub(crate) fn validate_openai_request(body: &Value) -> Result<(), &'static str> {
    let mut count = 0usize;
    if let Some(messages) = body.get("messages").and_then(Value::as_array) {
        for message in messages {
            if let Some(parts) = message.get("content").and_then(Value::as_array) {
                for part in parts {
                    if part.get("type").and_then(Value::as_str) == Some("image_url") {
                        count += 1;
                        if count > MAX_INLINE_IMAGES_PER_REQUEST {
                            return Err("A request may contain at most 8 inline images");
                        }
                        let url = part
                            .pointer("/image_url/url")
                            .and_then(Value::as_str)
                            .ok_or("image_url parts require an image_url.url string")?;
                        parse_data_url(url)?;
                    }
                }
            }
        }
    }
    Ok(())
}

fn signature_matches(media_type: &str, bytes: &[u8]) -> bool {
    match media_type {
        "image/jpeg" => bytes.starts_with(&[0xff, 0xd8, 0xff]),
        "image/png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "image/gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        "image/webp" => bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP",
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";

    #[test]
    fn parses_inline_images_and_checks_declared_type_against_file_signature() {
        let image = parse_data_url(&format!("data:image/png;base64,{PNG}")).unwrap();
        assert_eq!(image.media_type, "image/png");
        assert_eq!(image.data, PNG);
        assert_eq!(
            image.openai_part()["image_url"]["url"],
            format!("data:image/png;base64,{PNG}")
        );
        assert_eq!(image.anthropic_block()["source"]["media_type"], "image/png");
        assert!(parse_data_url(&format!("data:image/jpeg;base64,{PNG}")).is_err());
    }

    #[test]
    fn rejects_remote_urls_non_base64_unsupported_and_invalid_payloads() {
        for value in [
            "https://example.test/image.png",
            "data:image/svg+xml;base64,PHN2Zz4=",
            "data:image/png,plain-text",
            "data:image/png;base64,not-base64!",
            "data:image/png;base64,AAAA",
        ] {
            assert!(parse_data_url(value).is_err(), "accepted {value}");
        }
        assert!(
            parse_data_url(&format!(
                "data:image/png;base64,{}",
                STANDARD.encode(vec![0_u8; MAX_INLINE_IMAGE_BYTES + 1])
            ))
            .is_err()
        );
    }

    #[test]
    fn validates_openai_image_parts_and_caps_image_count() {
        let image = json!({
            "type":"image_url",
            "image_url":{"url":format!("data:image/png;base64,{PNG}")}
        });
        assert!(
            validate_openai_request(&json!({"messages":[{"content":[image.clone()]}]})).is_ok()
        );
        let invalid = json!({
            "messages":[{"content":[{"type":"image_url","image_url":{"url":"https://example.test/image.png"}}]}]
        });
        assert!(validate_openai_request(&invalid).is_err());
        let repeated = vec![image; MAX_INLINE_IMAGES_PER_REQUEST + 1];
        let too_many = json!({"messages":[{"content":repeated}]});
        assert_eq!(
            validate_openai_request(&too_many),
            Err("A request may contain at most 8 inline images")
        );
    }

    #[test]
    fn translates_anthropic_base64_sources_but_rejects_remote_sources() {
        let source = json!({"type":"base64","media_type":"image/png","data":PNG});
        let image = anthropic_source_to_openai_part(&source).unwrap();
        assert_eq!(
            image["image_url"]["url"],
            format!("data:image/png;base64,{PNG}")
        );
        assert!(
            anthropic_source_to_openai_part(
                &json!({"type":"url","url":"https://example.test/i.png"})
            )
            .is_err()
        );
    }
}
