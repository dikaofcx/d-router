use serde_json::Value;
use std::time::Duration;

const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

/// Sends the request through an optional Headroom `/v1/compress` proxy.
/// Fails open: any transport, status, size, or shape problem leaves the body
/// untouched so routing continues with the original prompt.
pub async fn compress_request(body: &mut Value, base_url: &str) -> bool {
    let endpoint = format!("{}/v1/compress", base_url.trim_end_matches('/'));
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
    {
        Ok(client) => client,
        Err(build_error) => {
            tracing::warn!(%build_error, "could not build Headroom HTTP client");
            return false;
        }
    };
    let response = match client.post(&endpoint).json(body).send().await {
        Ok(response) => response,
        Err(transport_error) => {
            tracing::warn!(%transport_error, "Headroom request failed; sending the original prompt");
            return false;
        }
    };
    if !response.status().is_success() {
        tracing::warn!(
            status = %response.status(),
            "Headroom returned an error; sending the original prompt"
        );
        return false;
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_RESPONSE_BYTES as u64)
    {
        tracing::warn!("Headroom response exceeded the size limit; sending the original prompt");
        return false;
    }
    let bytes = match response.bytes().await {
        Ok(bytes) => bytes,
        Err(read_error) => {
            tracing::warn!(%read_error, "could not read Headroom response");
            return false;
        }
    };
    if bytes.len() > MAX_RESPONSE_BYTES {
        tracing::warn!("Headroom response exceeded the size limit; sending the original prompt");
        return false;
    }
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        tracing::warn!("Headroom returned invalid JSON; sending the original prompt");
        return false;
    };
    let Some(messages) = value.get("messages").and_then(Value::as_array) else {
        tracing::warn!("Headroom response had no messages; sending the original prompt");
        return false;
    };
    if messages.is_empty() {
        return false;
    }
    body["messages"] = Value::Array(messages.clone());
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, routing::post};
    use serde_json::json;
    use tokio::net::TcpListener;

    async fn spawn(router: Router) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        format!("http://{address}")
    }

    #[tokio::test]
    async fn replaces_messages_with_the_compressed_response() {
        let base = spawn(Router::new().route(
            "/v1/compress",
            post(|Json(_body): Json<Value>| async move {
                Json(json!({"messages":[{"role":"user","content":"compressed"}]}))
            }),
        ))
        .await;
        let mut body = json!({"model":"m","messages":[{"role":"user","content":"long"}]});
        assert!(compress_request(&mut body, &base).await);
        assert_eq!(body["messages"][0]["content"], "compressed");
        assert_eq!(body["model"], "m");
    }

    #[tokio::test]
    async fn keeps_the_original_body_when_headroom_fails() {
        let base = spawn(Router::new().route(
            "/v1/compress",
            post(|| async { (axum::http::StatusCode::BAD_GATEWAY, "nope") }),
        ))
        .await;
        let mut body = json!({"model":"m","messages":[{"role":"user","content":"long"}]});
        let before = body.clone();
        assert!(!compress_request(&mut body, &base).await);
        assert_eq!(body, before);
    }

    #[tokio::test]
    async fn keeps_the_original_body_when_the_response_shape_is_wrong() {
        let base = spawn(Router::new().route(
            "/v1/compress",
            post(|| async { Json(json!({"text":"not a chat body"})) }),
        ))
        .await;
        let mut body = json!({"model":"m","messages":[{"role":"user","content":"long"}]});
        let before = body.clone();
        assert!(!compress_request(&mut body, &base).await);
        assert_eq!(body, before);
    }
}
