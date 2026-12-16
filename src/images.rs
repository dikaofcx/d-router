use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::StreamExt;
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use serde_json::{Value, json};
use std::{future::Future, time::Duration};
use url::Url;

use crate::network;

pub const MAX_INLINE_IMAGE_BYTES: usize = 1024 * 1024;
const MAX_INLINE_IMAGES_PER_REQUEST: usize = 8;
const REMOTE_IMAGE_FETCH_TIMEOUT: Duration = Duration::from_secs(8);
const REMOTE_IMAGE_ACCEPT: &str = "image/jpeg,image/png,image/gif,image/webp";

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
        _ => return Err("Supported image types are JPEG, PNG, GIF, and WebP"),
    };
    let max_encoded_len = MAX_INLINE_IMAGE_BYTES.div_ceil(3) * 4;
    if encoded.is_empty() || encoded.len() > max_encoded_len {
        return Err("Image is empty or exceeds the 1 MiB decoded limit");
    }
    let decoded = STANDARD
        .decode(encoded)
        .map_err(|_| "Image data is not valid base64")?;
    if decoded.is_empty() || decoded.len() > MAX_INLINE_IMAGE_BYTES {
        return Err("Image is empty or exceeds the 1 MiB decoded limit");
    }
    if !signature_matches(media_type, &decoded) {
        return Err("Image bytes do not match the declared image type");
    }
    Ok(InlineImage {
        media_type,
        data: STANDARD.encode(decoded),
    })
}

/// Check URL shape only; `fetch_remote_image` performs DNS/public-address enforcement.
pub(crate) fn validate_remote_image_url(raw: &str) -> Result<(), &'static str> {
    if raw.len() > 2_048 {
        return Err("Remote image URL is too long");
    }
    let url = Url::parse(raw).map_err(|_| "Remote image URL is invalid")?;
    if url.scheme() != "https"
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.port().is_some_and(|port| port != 443)
    {
        return Err("Remote images must use a valid HTTPS URL on port 443");
    }
    Ok(())
}

pub(crate) async fn fetch_remote_image(raw_url: &str) -> Result<InlineImage, String> {
    validate_remote_image_url(raw_url).map_err(str::to_owned)?;
    tokio::time::timeout(REMOTE_IMAGE_FETCH_TIMEOUT, async {
        let (client, url) = network::prepare_public_client(raw_url, REMOTE_IMAGE_FETCH_TIMEOUT)
            .await
            .map_err(|_| "Remote image URL is blocked or could not be resolved".to_owned())?;
        fetch_image_with_client(&client, url).await
    })
    .await
    .map_err(|_| "Remote image fetch timed out".to_owned())?
}

async fn fetch_image_with_client(
    client: &reqwest::Client,
    url: Url,
) -> Result<InlineImage, String> {
    let response = client
        .get(url)
        .header(ACCEPT, REMOTE_IMAGE_ACCEPT)
        .send()
        .await
        .map_err(|_| "Remote image could not be fetched".to_owned())?;
    image_from_response(response).await
}

async fn image_from_response(response: reqwest::Response) -> Result<InlineImage, String> {
    if !response.status().is_success() {
        return Err("Remote image server returned a non-success status".to_owned());
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_INLINE_IMAGE_BYTES as u64)
    {
        return Err("Remote image exceeds the 1 MiB limit".to_owned());
    }
    let media_type = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .and_then(|value| match value.as_str() {
            "image/jpeg" => Some("image/jpeg"),
            "image/png" => Some("image/png"),
            "image/gif" => Some("image/gif"),
            "image/webp" => Some("image/webp"),
            _ => None,
        })
        .ok_or_else(|| "Remote image has a missing or unsupported Content-Type".to_owned())?;

    let mut stream = response.bytes_stream();
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| "Remote image response could not be read".to_owned())?;
        if bytes.len().saturating_add(chunk.len()) > MAX_INLINE_IMAGE_BYTES {
            return Err("Remote image exceeds the 1 MiB limit".to_owned());
        }
        bytes.extend_from_slice(&chunk);
    }
    if bytes.is_empty() {
        return Err("Remote image is empty".to_owned());
    }
    if !signature_matches(media_type, &bytes) {
        return Err("Remote image bytes do not match its Content-Type".to_owned());
    }
    Ok(InlineImage {
        media_type,
        data: STANDARD.encode(bytes),
    })
}

pub(crate) fn anthropic_source_to_openai_part(source: &Value) -> Result<Value, &'static str> {
    match source.get("type").and_then(Value::as_str) {
        Some("base64") => {
            let media_type = source
                .get("media_type")
                .and_then(Value::as_str)
                .ok_or("Anthropic image source requires media_type")?;
            let data = source
                .get("data")
                .and_then(Value::as_str)
                .ok_or("Anthropic image source requires base64 data")?;
            parse_data_url(&format!("data:{media_type};base64,{data}"))
                .map(|image| image.openai_part())
        }
        Some("url") => {
            let url = source
                .get("url")
                .and_then(Value::as_str)
                .ok_or("Anthropic URL image source requires a URL")?;
            validate_remote_image_url(url)?;
            Ok(json!({"type":"image_url","image_url":{"url":url}}))
        }
        _ => Err("Anthropic image source must be base64 or an HTTPS URL"),
    }
}

/// Fetch remote image references under network policy, replacing them with validated data URLs.
pub(crate) async fn normalize_openai_request(body: &mut Value) -> Result<(), String> {
    normalize_openai_request_with(body, |url| async move { fetch_remote_image(&url).await }).await
}

async fn normalize_openai_request_with<F, Fut>(
    body: &mut Value,
    mut fetcher: F,
) -> Result<(), String>
where
    F: FnMut(String) -> Fut,
    Fut: Future<Output = Result<InlineImage, String>>,
{
    let refs = openai_image_refs(body)?;
    for (message_index, part_index, url) in refs {
        if url.starts_with("data:") {
            continue;
        }
        let image = fetcher(url).await?;
        let pointer = format!("/messages/{message_index}/content/{part_index}/image_url/url");
        let Some(target) = body.pointer_mut(&pointer) else {
            return Err("Could not normalize an image URL in the request".to_owned());
        };
        *target = json!(image.data_url());
    }
    validate_openai_request(body).map_err(str::to_owned)
}

fn openai_image_refs(body: &Value) -> Result<Vec<(usize, usize, String)>, String> {
    let mut refs = Vec::new();
    if let Some(messages) = body.get("messages").and_then(Value::as_array) {
        for (message_index, message) in messages.iter().enumerate() {
            let Some(parts) = message.get("content").and_then(Value::as_array) else {
                continue;
            };
            for (part_index, part) in parts.iter().enumerate() {
                if part.get("type").and_then(Value::as_str) != Some("image_url") {
                    continue;
                }
                if refs.len() == MAX_INLINE_IMAGES_PER_REQUEST {
                    return Err("A request may contain at most 8 images".to_owned());
                }
                let url = part
                    .pointer("/image_url/url")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "image_url parts require an image_url.url string".to_owned())?;
                if url.starts_with("data:") {
                    parse_data_url(url).map_err(str::to_owned)?;
                } else {
                    validate_remote_image_url(url).map_err(str::to_owned)?;
                }
                refs.push((message_index, part_index, url.to_owned()));
            }
        }
    }
    Ok(refs)
}

pub(crate) async fn normalize_anthropic_request(input: &mut Value) -> Result<(), String> {
    normalize_anthropic_request_with(input, |url| async move { fetch_remote_image(&url).await })
        .await
}

async fn normalize_anthropic_request_with<F, Fut>(
    input: &mut Value,
    mut fetcher: F,
) -> Result<(), String>
where
    F: FnMut(String) -> Fut,
    Fut: Future<Output = Result<InlineImage, String>>,
{
    let mut refs = Vec::new();
    if let Some(messages) = input.get("messages").and_then(Value::as_array) {
        let mut count = 0usize;
        for (message_index, message) in messages.iter().enumerate() {
            if let Some(blocks) = message.get("content").and_then(Value::as_array) {
                for (block_index, block) in blocks.iter().enumerate() {
                    collect_anthropic_image_refs(
                        block,
                        &format!("/messages/{message_index}/content/{block_index}"),
                        &mut refs,
                        &mut count,
                    )?;
                }
            }
        }
    }
    for (pointer, url) in refs {
        let image = fetcher(url).await?;
        let Some(source) = input.pointer_mut(&format!("{pointer}/source")) else {
            return Err("Could not normalize an Anthropic image URL".to_owned());
        };
        *source = json!({
            "type":"base64",
            "media_type":image.media_type,
            "data":image.data
        });
    }
    Ok(())
}

fn collect_anthropic_image_refs(
    value: &Value,
    pointer: &str,
    refs: &mut Vec<(String, String)>,
    count: &mut usize,
) -> Result<(), String> {
    if value.get("type").and_then(Value::as_str) == Some("image") {
        *count += 1;
        if *count > MAX_INLINE_IMAGES_PER_REQUEST {
            return Err("A request may contain at most 8 images".to_owned());
        }
        let source = value.get("source").unwrap_or(&Value::Null);
        match source.get("type").and_then(Value::as_str) {
            Some("base64") => {
                anthropic_source_to_openai_part(source).map_err(str::to_owned)?;
            }
            Some("url") => {
                let url = source
                    .get("url")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "Anthropic URL image source requires a URL".to_owned())?;
                validate_remote_image_url(url).map_err(str::to_owned)?;
                refs.push((pointer.to_owned(), url.to_owned()));
            }
            _ => return Err("Anthropic image source must be base64 or an HTTPS URL".to_owned()),
        }
    }
    if let Some(content) = value.get("content").and_then(Value::as_array) {
        for (index, item) in content.iter().enumerate() {
            collect_anthropic_image_refs(item, &format!("{pointer}/content/{index}"), refs, count)?;
        }
    }
    Ok(())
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
                            return Err("A request may contain at most 8 images");
                        }
                        let url = part
                            .pointer("/image_url/url")
                            .and_then(Value::as_str)
                            .ok_or("image_url parts require an image_url.url string")?;
                        if url.starts_with("data:") {
                            parse_data_url(url)?;
                        } else {
                            validate_remote_image_url(url)?;
                        }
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
    use reqwest::redirect::Policy;
    use serde_json::json;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";

    fn png_image() -> InlineImage {
        InlineImage {
            media_type: "image/png",
            data: PNG.to_owned(),
        }
    }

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
    fn rejects_remote_urls_non_base64_unsupported_and_invalid_payloads_as_inline_data() {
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
    fn validates_remote_url_shape_and_rejects_non_https_unusual_ports_and_credentials() {
        assert!(validate_remote_image_url("https://cdn.example.test/image.png?sig=ok").is_ok());
        for value in [
            "http://cdn.example.test/image.png",
            "https://cdn.example.test:8443/image.png",
            "https://user:pass@cdn.example.test/image.png",
            "https://cdn.example.test/image.png#fragment",
        ] {
            assert!(
                validate_remote_image_url(value).is_err(),
                "accepted {value}"
            );
        }
        let too_long = format!("https://cdn.example.test/{}", "a".repeat(2_100));
        assert!(validate_remote_image_url(&too_long).is_err());
    }

    #[tokio::test]
    async fn public_image_client_rejects_loopback_before_connecting() {
        assert!(
            network::prepare_public_client("https://127.0.0.1/image.png", Duration::from_secs(1))
                .await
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
        let remote = json!({
            "messages":[{"content":[{"type":"image_url","image_url":{"url":"https://example.test/image.png"}}]}]
        });
        assert!(validate_openai_request(&remote).is_ok());
        let invalid = json!({
            "messages":[{"content":[{"type":"image_url","image_url":{"url":"http://example.test/image.png"}}]}]
        });
        assert!(validate_openai_request(&invalid).is_err());
        let repeated = vec![image; MAX_INLINE_IMAGES_PER_REQUEST + 1];
        let too_many = json!({"messages":[{"content":repeated}]});
        assert_eq!(
            validate_openai_request(&too_many),
            Err("A request may contain at most 8 images")
        );
    }

    #[tokio::test]
    async fn normalizes_openai_and_anthropic_remote_image_urls_before_translation() {
        let mut openai = json!({
            "messages":[{"role":"user","content":[
                {"type":"text","text":"describe"},
                {"type":"image_url","image_url":{"url":"https://cdn.example.test/image.png"}}
            ]}]
        });
        let image = png_image();
        normalize_openai_request_with(&mut openai, move |_| {
            let image = image.clone();
            async move { Ok(image) }
        })
        .await
        .unwrap();
        assert_eq!(
            openai["messages"][0]["content"][1]["image_url"]["url"],
            format!("data:image/png;base64,{PNG}")
        );

        let mut anthropic = json!({
            "messages":[{"role":"user","content":[
                {"type":"image","source":{"type":"url","url":"https://cdn.example.test/image.png"}}
            ]}]
        });
        let image = png_image();
        normalize_anthropic_request_with(&mut anthropic, move |_| {
            let image = image.clone();
            async move { Ok(image) }
        })
        .await
        .unwrap();
        assert_eq!(
            anthropic["messages"][0]["content"][0]["source"],
            json!({"type":"base64","media_type":"image/png","data":PNG})
        );
    }

    #[tokio::test]
    async fn rejects_malformed_anthropic_url_source_and_caps_nested_images() {
        let mut invalid = json!({
            "messages":[{"content":[{"type":"image","source":{"type":"url","url":"http://example.test/image.png"}}]}]
        });
        assert!(normalize_anthropic_request(&mut invalid).await.is_err());

        let images = (0..MAX_INLINE_IMAGES_PER_REQUEST + 1)
            .map(|_| json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":PNG}}))
            .collect::<Vec<_>>();
        let mut too_many =
            json!({"messages":[{"content":[{"type":"tool_result","content":images}]}]});
        assert!(normalize_anthropic_request(&mut too_many).await.is_err());
    }

    async fn mock_response(raw_response: Vec<u8>) -> Result<InlineImage, String> {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let may_close_early = raw_response.len() > MAX_INLINE_IMAGE_BYTES;
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0_u8; 2_048];
            let _ = stream.read(&mut request).await.unwrap();
            if let Err(error) = stream.write_all(&raw_response).await {
                assert!(
                    may_close_early
                        && matches!(
                            error.kind(),
                            std::io::ErrorKind::BrokenPipe
                                | std::io::ErrorKind::ConnectionReset
                                | std::io::ErrorKind::ConnectionAborted
                        ),
                    "unexpected mock response write failure: {error}"
                );
            }
        });
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .redirect(Policy::none())
            .no_proxy()
            .build()
            .unwrap();
        let result = fetch_image_with_client(
            &client,
            Url::parse(&format!("http://{address}/image")).unwrap(),
        )
        .await;
        server.await.unwrap();
        result
    }

    fn http_response(status: &str, headers: &str, body: &[u8]) -> Vec<u8> {
        let mut response = format!(
            "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        response.extend_from_slice(body);
        response
    }

    #[tokio::test]
    async fn fetch_accepts_only_successful_supported_images_with_matching_signatures() {
        let bytes = STANDARD.decode(PNG).unwrap();
        let response = http_response(
            "200 OK",
            "Content-Type: image/png; charset=binary\r\n",
            &bytes,
        );
        let image = mock_response(response).await.unwrap();
        assert_eq!(image.media_type, "image/png");
        assert_eq!(image.data, PNG);

        let mismatch = http_response("200 OK", "Content-Type: image/jpeg\r\n", &bytes);
        assert!(mock_response(mismatch).await.is_err());

        let unsupported = http_response("200 OK", "Content-Type: text/html\r\n", &bytes);
        assert!(mock_response(unsupported).await.is_err());

        let redirect = http_response(
            "302 Found",
            "Location: https://cdn.example.test/private\r\n",
            &[],
        );
        assert!(mock_response(redirect).await.is_err());
    }

    #[tokio::test]
    async fn fetch_stream_enforces_size_limit_without_trusting_content_length() {
        let bytes = vec![0_u8; MAX_INLINE_IMAGE_BYTES + 1];
        let mut response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n",
            bytes.len()
        )
        .into_bytes();
        response.extend_from_slice(&bytes);
        response.extend_from_slice(b"\r\n0\r\n\r\n");
        assert!(mock_response(response).await.is_err());

        let too_large = http_response(
            "200 OK",
            "Content-Type: image/png\r\n",
            &vec![0_u8; MAX_INLINE_IMAGE_BYTES + 1],
        );
        assert!(mock_response(too_large).await.is_err());
    }
}
