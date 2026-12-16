use crate::config::{OAuthConfig, OAuthGrantType, TokenRequestEncoding};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    time::{Duration, Instant},
};
use url::Url;

pub const CALLBACK_PATH: &str = "/oauth/callback";
pub const FLOW_TTL: Duration = Duration::from_secs(300);

#[derive(Clone, Debug)]
pub struct PendingOAuth {
    pub provider_id: String,
    pub account_id: String,
    pub config: OAuthConfig,
    pub code_verifier: String,
    pub expires_at: Instant,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CallbackParams {
    pub state: String,
    pub code: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefreshDisposition {
    Terminal,
    Transient,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RefreshFailureClassification {
    pub disposition: RefreshDisposition,
    pub reason_code: &'static str,
}

pub fn classify_refresh_failure(status: Option<u16>, body: &[u8]) -> RefreshFailureClassification {
    const ERROR_BODY_LIMIT: usize = 16 * 1024;
    if body.len() <= ERROR_BODY_LIMIT
        && let Ok(value) = serde_json::from_slice::<serde_json::Value>(body)
    {
        for key in ["error", "error_code", "code"] {
            if let Some(code) = value.get(key).and_then(serde_json::Value::as_str) {
                let normalized = code.trim().to_ascii_lowercase();
                let reason = match normalized.as_str() {
                    "invalid_grant" => Some("invalid_grant"),
                    "refresh_token_reused" | "refresh_token_reuse" => Some("refresh_token_reused"),
                    "refresh_token_expired" | "token_expired" => Some("refresh_token_expired"),
                    "refresh_token_invalidated" | "invalid_token" => {
                        Some("refresh_token_invalidated")
                    }
                    _ => None,
                };
                if let Some(reason_code) = reason {
                    return RefreshFailureClassification {
                        disposition: RefreshDisposition::Terminal,
                        reason_code,
                    };
                }
            }
        }
    }
    match status {
        None => RefreshFailureClassification {
            disposition: RefreshDisposition::Transient,
            reason_code: "transport_error",
        },
        Some(408 | 425) => RefreshFailureClassification {
            disposition: RefreshDisposition::Transient,
            reason_code: "timeout",
        },
        Some(429) => RefreshFailureClassification {
            disposition: RefreshDisposition::Transient,
            reason_code: "rate_limited",
        },
        Some(500..=599) => RefreshFailureClassification {
            disposition: RefreshDisposition::Transient,
            reason_code: "upstream_unavailable",
        },
        Some(_) => RefreshFailureClassification {
            disposition: RefreshDisposition::Other,
            reason_code: "unclassified_oauth_error",
        },
    }
}

pub fn token_request(
    request: reqwest::RequestBuilder,
    config: &OAuthConfig,
    mut fields: Vec<(String, String)>,
) -> Result<reqwest::RequestBuilder, String> {
    let mut seen = HashSet::new();
    for (key, value) in &fields {
        if key.is_empty()
            || key.len() > 64
            || !key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            || !seen.insert(key.as_str())
            || matches!(key.as_str(), "client_id" | "client_secret")
            || value.len() > 16_384
            || value.chars().any(char::is_control)
        {
            return Err("OAuth token request fields are invalid".to_owned());
        }
    }

    if config.policy.is_some() {
        let grant = match fields
            .iter()
            .find(|(key, _)| key == "grant_type")
            .map(|(_, value)| value.as_str())
        {
            Some("authorization_code") => OAuthGrantType::AuthorizationCode,
            Some("urn:ietf:params:oauth:grant-type:device_code") => OAuthGrantType::DeviceCode,
            Some("refresh_token") => OAuthGrantType::RefreshToken,
            _ => return Err("OAuth grant type is not supported by policy".to_owned()),
        };
        config.validate_grant(grant)?;
    }

    let client_id = config
        .client_id
        .as_deref()
        .filter(|value| !value.is_empty());
    let client_secret = config
        .client_secret
        .as_deref()
        .filter(|value| !value.is_empty());
    let mut request = request;
    match config.token_request_encoding {
        TokenRequestEncoding::Form => {
            if let Some(value) = client_id {
                fields.push(("client_id".to_owned(), value.to_owned()));
            }
            if let Some(value) = client_secret {
                fields.push(("client_secret".to_owned(), value.to_owned()));
            }
            Ok(request.form(&fields))
        }
        TokenRequestEncoding::Basic => {
            let client_id =
                client_id.ok_or("OAuth client ID is required for Basic token authentication")?;
            let client_secret = client_secret
                .ok_or("OAuth client secret is required for Basic token authentication")?;
            let credentials = format!(
                "{}:{}",
                form_encode_component(client_id),
                form_encode_component(client_secret)
            );
            request = request.header(
                reqwest::header::AUTHORIZATION,
                format!("Basic {}", STANDARD.encode(credentials)),
            );
            Ok(request.form(&fields))
        }
        TokenRequestEncoding::Json => {
            if let Some(value) = client_id {
                fields.push(("client_id".to_owned(), value.to_owned()));
            }
            if let Some(value) = client_secret {
                fields.push(("client_secret".to_owned(), value.to_owned()));
            }
            let body: serde_json::Map<String, serde_json::Value> = fields
                .into_iter()
                .map(|(key, value)| (key, serde_json::Value::String(value)))
                .collect();
            Ok(request.json(&body))
        }
        TokenRequestEncoding::PublicClient => {
            if client_secret.is_some() {
                return Err(
                    "Public-client token authentication cannot use a client secret".to_owned(),
                );
            }
            let client_id = client_id
                .ok_or("OAuth client ID is required for public-client token authentication")?;
            fields.push(("client_id".to_owned(), client_id.to_owned()));
            Ok(request.form(&fields))
        }
    }
}

fn form_encode_component(value: &str) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .append_pair("v", value)
        .finish()
        .strip_prefix("v=")
        .unwrap_or_default()
        .to_owned()
}

pub fn validate_endpoint(value: &str) -> Result<Url, String> {
    if value.len() > 2048 {
        return Err("OAuth endpoint URL is too long".to_owned());
    }
    let parsed = Url::parse(value).map_err(|_| "Enter a valid OAuth endpoint URL".to_owned())?;
    validate_authority(&parsed)?;
    if parsed.fragment().is_some() {
        return Err("OAuth endpoint URLs must not contain a fragment".to_owned());
    }
    Ok(parsed)
}

pub fn validate_redirect_uri(value: &str) -> Result<Url, String> {
    if value.len() > 2048 {
        return Err("OAuth redirect URI is too long".to_owned());
    }
    let parsed = Url::parse(value).map_err(|_| "Enter a valid OAuth redirect URI".to_owned())?;
    validate_authority(&parsed)?;
    if parsed.fragment().is_some() || parsed.query().is_some() {
        return Err("OAuth redirect URI must not contain a query or fragment".to_owned());
    }
    if parsed.path() != CALLBACK_PATH {
        return Err(format!("OAuth redirect URI path must be {CALLBACK_PATH}"));
    }
    Ok(parsed)
}

fn validate_authority(parsed: &Url) -> Result<(), String> {
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("OAuth URLs must not contain embedded credentials".to_owned());
    }
    let host = parsed.host_str().unwrap_or_default();
    if host.is_empty() {
        return Err("OAuth URLs must include a host".to_owned());
    }
    match parsed.scheme() {
        "https" => Ok(()),
        "http" if is_loopback(host) => Ok(()),
        "http" => {
            Err("Use HTTPS for remote OAuth endpoints; HTTP is allowed only on loopback".to_owned())
        }
        _ => Err("OAuth URLs must use HTTPS (or HTTP on loopback)".to_owned()),
    }
}

fn is_loopback(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

pub fn build_authorization_url(
    config: &OAuthConfig,
    state: &str,
    challenge: &str,
) -> Result<String, String> {
    config.validate_grant(OAuthGrantType::AuthorizationCode)?;
    let auth_url = config
        .authorization_url
        .as_deref()
        .ok_or("OAuth authorization endpoint is not configured")?;
    let client_id = config
        .client_id
        .as_deref()
        .ok_or("OAuth client ID is not configured")?;
    let redirect_uri = config
        .redirect_uri
        .as_deref()
        .ok_or("OAuth redirect URI is not configured")?;
    let mut url = validate_endpoint(auth_url)?;
    let reserved = [
        "response_type",
        "client_id",
        "redirect_uri",
        "scope",
        "state",
        "code_challenge",
        "code_challenge_method",
    ];
    if url
        .query_pairs()
        .any(|(key, _)| reserved.contains(&key.as_ref()))
    {
        return Err(
            "Authorization endpoint already contains an OAuth protocol parameter".to_owned(),
        );
    }
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("state", state)
        .append_pair("code_challenge", challenge)
        .append_pair("code_challenge_method", "S256");
    if let Some(scope) = config
        .scope
        .as_deref()
        .filter(|scope| !scope.trim().is_empty())
    {
        url.query_pairs_mut().append_pair("scope", scope.trim());
    }
    Ok(url.into())
}

pub fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

pub fn validate_callback_request(
    host_header: Option<&str>,
    request_uri: &axum::http::Uri,
    redirect_uri: &str,
    peer_address: Option<std::net::SocketAddr>,
) -> bool {
    let Some(host_header) = host_header else {
        return false;
    };
    let Ok(expected) = validate_redirect_uri(redirect_uri) else {
        return false;
    };
    if request_uri.path() != CALLBACK_PATH
        || request_uri
            .scheme_str()
            .is_some_and(|scheme| scheme != expected.scheme())
        || !authority_matches_redirect(host_header, &expected)
        || request_uri
            .authority()
            .is_some_and(|authority| !authority_matches_redirect(authority.as_str(), &expected))
    {
        return false;
    }

    if expected.host_str().is_some_and(is_loopback) {
        return peer_address.is_some_and(|address| address.ip().is_loopback());
    }
    true
}

fn authority_matches_redirect(authority: &str, expected: &Url) -> bool {
    let Ok(actual) = Url::parse(&format!("{}://{authority}", expected.scheme())) else {
        return false;
    };
    actual.path() == "/"
        && actual.query().is_none()
        && actual.fragment().is_none()
        && actual.username().is_empty()
        && actual.password().is_none()
        && actual
            .host_str()
            .is_some_and(|host| host.eq_ignore_ascii_case(expected.host_str().unwrap_or_default()))
        && actual.port_or_known_default() == expected.port_or_known_default()
}

pub fn parse_callback_query(raw: Option<&str>) -> Result<CallbackParams, String> {
    let raw = raw.ok_or("OAuth callback is missing its query parameters")?;
    if raw.len() > 12_000 {
        return Err("OAuth callback query is too large".to_owned());
    }
    let mut values = std::collections::HashMap::new();
    for (key, value) in url::form_urlencoded::parse(raw.as_bytes()) {
        if !matches!(
            key.as_ref(),
            "state" | "code" | "error" | "error_description" | "error_uri"
        ) {
            return Err("OAuth callback contains an unsupported parameter".to_owned());
        }
        if values
            .insert(key.into_owned(), value.into_owned())
            .is_some()
        {
            return Err("OAuth callback contains duplicate parameters".to_owned());
        }
    }
    let state = values
        .remove("state")
        .ok_or("OAuth callback has no state")?;
    if !(32..=128).contains(&state.len())
        || !state
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return Err("OAuth callback state is malformed".to_owned());
    }
    if let Some(value) = values.get("error_description")
        && (value.len() > 2048 || value.chars().any(char::is_control))
    {
        return Err("OAuth callback error details are malformed".to_owned());
    }
    if let Some(value) = values.get("error_uri")
        && (value.len() > 2048 || value.chars().any(char::is_control))
    {
        return Err("OAuth callback error details are malformed".to_owned());
    }
    if !values.contains_key("error")
        && (values.contains_key("error_description") || values.contains_key("error_uri"))
    {
        return Err("OAuth callback error details have no error code".to_owned());
    }
    let code = values.remove("code");
    if let Some(value) = code.as_deref()
        && (value.is_empty() || value.len() > 4096 || value.chars().any(char::is_control))
    {
        return Err("OAuth callback authorization code is malformed".to_owned());
    }
    let error = values.remove("error");
    if let Some(value) = error.as_deref()
        && (value.is_empty() || value.len() > 256 || value.chars().any(char::is_control))
    {
        return Err("OAuth callback error is malformed".to_owned());
    }
    if code.is_some() == error.is_some() {
        return Err(
            "OAuth callback must contain either a code or an authorization error".to_owned(),
        );
    }
    Ok(CallbackParams { state, code, error })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_request(config: &OAuthConfig, fields: Vec<(String, String)>) -> reqwest::Request {
        token_request(
            reqwest::Client::new().post("https://auth.example.test/token"),
            config,
            fields,
        )
        .unwrap()
        .build()
        .unwrap()
    }

    fn token_fields(request: &reqwest::Request) -> HashSet<(String, String)> {
        let body = request.body().and_then(reqwest::Body::as_bytes).unwrap();
        url::form_urlencoded::parse(body)
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect()
    }

    #[test]
    fn refresh_error_classifier_separates_terminal_tokens_from_retryable_transport() {
        for (body, reason) in [
            (r#"{"error":"invalid_grant"}"#, "invalid_grant"),
            (
                r#"{"error_code":"refresh_token_reused"}"#,
                "refresh_token_reused",
            ),
            (
                r#"{"code":"refresh_token_expired"}"#,
                "refresh_token_expired",
            ),
            (r#"{"error":"invalid_token"}"#, "refresh_token_invalidated"),
        ] {
            assert_eq!(
                classify_refresh_failure(Some(400), body.as_bytes()),
                RefreshFailureClassification {
                    disposition: RefreshDisposition::Terminal,
                    reason_code: reason,
                }
            );
        }
        for (status, reason) in [
            (None, "transport_error"),
            (Some(408), "timeout"),
            (Some(429), "rate_limited"),
            (Some(503), "upstream_unavailable"),
        ] {
            let result = classify_refresh_failure(status, b"not-json");
            assert_eq!(result.disposition, RefreshDisposition::Transient);
            assert_eq!(result.reason_code, reason);
        }
        assert_eq!(
            classify_refresh_failure(Some(401), br#"{"error":"invalid_client"}"#).disposition,
            RefreshDisposition::Other
        );
    }

    #[test]
    fn refresh_error_classifier_ignores_oversized_bodies_and_noncanonical_descriptions() {
        let oversized = format!(
            r#"{{"error":"invalid_grant","padding":"{}"}}"#,
            "x".repeat(20_000)
        );
        assert_eq!(
            classify_refresh_failure(Some(400), oversized.as_bytes()).disposition,
            RefreshDisposition::Other
        );
        assert_eq!(
            classify_refresh_failure(
                Some(400),
                br#"{"error":"temporarily_unavailable","error_description":"invalid_grant secret=do-not-leak"}"#,
            )
            .reason_code,
            "unclassified_oauth_error"
        );
    }

    #[test]
    fn token_request_defaults_to_legacy_form_client_secret_post() {
        let config: OAuthConfig = serde_json::from_value(serde_json::json!({
            "client_id":"client-id",
            "client_secret":"client-secret"
        }))
        .unwrap();
        assert_eq!(config.token_request_encoding, TokenRequestEncoding::Form);

        let request = build_request(
            &config,
            vec![("grant_type".to_owned(), "refresh_token".to_owned())],
        );
        let fields = token_fields(&request);
        assert!(fields.contains(&("grant_type".to_owned(), "refresh_token".to_owned())));
        assert!(fields.contains(&("client_id".to_owned(), "client-id".to_owned())));
        assert!(fields.contains(&("client_secret".to_owned(), "client-secret".to_owned())));
        assert!(
            request
                .headers()
                .get(reqwest::header::AUTHORIZATION)
                .is_none()
        );
    }

    #[test]
    fn basic_token_auth_uses_oauth_form_encoded_credentials_only_in_header() {
        let config = OAuthConfig {
            client_id: Some("client: id".to_owned()),
            client_secret: Some("secret+value".to_owned()),
            token_request_encoding: TokenRequestEncoding::Basic,
            ..OAuthConfig::default()
        };
        let request = build_request(
            &config,
            vec![("grant_type".to_owned(), "refresh_token".to_owned())],
        );
        let authorization = request
            .headers()
            .get(reqwest::header::AUTHORIZATION)
            .unwrap()
            .to_str()
            .unwrap();
        let encoded = authorization.strip_prefix("Basic ").unwrap();
        assert_eq!(
            String::from_utf8(STANDARD.decode(encoded).unwrap()).unwrap(),
            "client%3A+id:secret%2Bvalue"
        );
        let fields = token_fields(&request);
        assert_eq!(fields.len(), 1);
        assert!(fields.contains(&("grant_type".to_owned(), "refresh_token".to_owned())));
    }

    #[test]
    fn json_token_auth_and_public_client_keep_credentials_in_the_declared_shape() {
        let json_config = OAuthConfig {
            client_id: Some("client-id".to_owned()),
            client_secret: Some("client-secret".to_owned()),
            token_request_encoding: TokenRequestEncoding::Json,
            ..OAuthConfig::default()
        };
        let json_request = build_request(
            &json_config,
            vec![("grant_type".to_owned(), "authorization_code".to_owned())],
        );
        assert_eq!(
            json_request.headers()[reqwest::header::CONTENT_TYPE],
            "application/json"
        );
        let json_body: serde_json::Value = serde_json::from_slice(
            json_request
                .body()
                .and_then(reqwest::Body::as_bytes)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(json_body["client_secret"], "client-secret");
        assert_eq!(json_body["client_id"], "client-id");

        let public_config = OAuthConfig {
            client_id: Some("public-client".to_owned()),
            token_request_encoding: TokenRequestEncoding::PublicClient,
            ..OAuthConfig::default()
        };
        let public_request = build_request(
            &public_config,
            vec![("grant_type".to_owned(), "refresh_token".to_owned())],
        );
        let public_fields = token_fields(&public_request);
        assert!(public_fields.contains(&("client_id".to_owned(), "public-client".to_owned())));
        assert!(!public_fields.iter().any(|(key, _)| key == "client_secret"));
        assert!(
            token_request(
                reqwest::Client::new().post("https://auth.example.test/token"),
                &OAuthConfig {
                    client_secret: Some("must-not-be-ignored".to_owned()),
                    ..public_config
                },
                Vec::new(),
            )
            .is_err()
        );
    }

    #[test]
    fn token_request_rejects_duplicate_reserved_or_control_character_fields() {
        let config = OAuthConfig::default();
        for fields in [
            vec![
                ("grant_type".to_owned(), "first".to_owned()),
                ("grant_type".to_owned(), "second".to_owned()),
            ],
            vec![("client_secret".to_owned(), "caller-controlled".to_owned())],
            vec![("grant_type".to_owned(), "refresh\ntoken".to_owned())],
        ] {
            assert!(
                token_request(
                    reqwest::Client::new().post("https://auth.example.test/token"),
                    &config,
                    fields,
                )
                .is_err()
            );
        }
    }

    #[test]
    fn device_code_token_request_uses_standard_grant_and_policy_gate() {
        let config = OAuthConfig {
            client_id: Some("device-client".to_owned()),
            policy: Some(crate::config::OAuthPolicy {
                allowed_grants: Some(vec![OAuthGrantType::DeviceCode]),
                ..crate::config::OAuthPolicy::default()
            }),
            ..OAuthConfig::default()
        };
        let request = token_request(
            reqwest::Client::new().post("https://auth.example.test/token"),
            &config,
            vec![
                (
                    "grant_type".to_owned(),
                    "urn:ietf:params:oauth:grant-type:device_code".to_owned(),
                ),
                ("device_code".to_owned(), "opaque-device-code".to_owned()),
            ],
        )
        .unwrap()
        .build()
        .unwrap();
        let fields = token_fields(&request);
        assert!(fields.iter().any(|(key, value)| key == "grant_type"
            && value == "urn:ietf:params:oauth:grant-type:device_code"));
        assert!(
            fields
                .iter()
                .any(|(key, value)| key == "device_code" && value == "opaque-device-code")
        );

        let disallowed = OAuthConfig {
            policy: Some(crate::config::OAuthPolicy {
                allowed_grants: Some(vec![OAuthGrantType::AuthorizationCode]),
                ..crate::config::OAuthPolicy::default()
            }),
            ..config
        };
        assert!(
            token_request(
                reqwest::Client::new().post("https://auth.example.test/token"),
                &disallowed,
                vec![(
                    "grant_type".to_owned(),
                    "urn:ietf:params:oauth:grant-type:device_code".to_owned(),
                )],
            )
            .is_err()
        );
    }

    #[test]
    fn endpoint_urls_require_https_or_loopback_without_embedded_credentials() {
        assert!(validate_endpoint("https://auth.example.test/oauth/authorize").is_ok());
        assert!(validate_endpoint("http://127.0.0.1:9000/token").is_ok());
        assert!(validate_endpoint("http://auth.example.test/token").is_err());
        assert!(validate_endpoint("https://user:pass@auth.example.test/token").is_err());
        assert!(validate_endpoint("https://auth.example.test/token#fragment").is_err());
    }

    #[test]
    fn redirect_uri_is_fixed_to_callback_path_and_matches_host_and_port() {
        let redirect = "http://127.0.0.1:20128/oauth/callback";
        let target: axum::http::Uri = "/oauth/callback?state=opaque".parse().unwrap();
        let local_peer = "127.0.0.1:45678".parse().unwrap();
        assert!(validate_redirect_uri(redirect).is_ok());
        assert!(validate_callback_request(
            Some("127.0.0.1:20128"),
            &target,
            redirect,
            Some(local_peer)
        ));
        assert!(!validate_callback_request(
            Some("127.0.0.1:20129"),
            &target,
            redirect,
            Some(local_peer)
        ));
        let remote_redirect = "https://auth.example.test/oauth/callback";
        assert!(validate_callback_request(
            Some("auth.example.test"),
            &target,
            remote_redirect,
            Some("203.0.113.9:45678".parse().unwrap())
        ));
        assert!(validate_redirect_uri("https://example.test/elsewhere").is_err());
        assert!(validate_redirect_uri("http://example.test/oauth/callback").is_err());
        assert!(
            validate_redirect_uri("http://127.0.0.1/oauth/callback?next=https://evil.test")
                .is_err()
        );
    }

    #[test]
    fn callback_request_is_bound_to_path_authority_scheme_and_loopback_peer() {
        let loopback = "http://127.0.0.1:20128/oauth/callback";
        let target: axum::http::Uri = "/oauth/callback?state=opaque".parse().unwrap();
        let local_peer = "127.0.0.1:45678".parse().unwrap();
        let remote_peer = "203.0.113.9:45678".parse().unwrap();
        assert!(validate_callback_request(
            Some("127.0.0.1:20128"),
            &target,
            loopback,
            Some(local_peer)
        ));
        assert!(!validate_callback_request(
            Some("127.0.0.1:20128"),
            &target,
            loopback,
            None
        ));
        assert!(!validate_callback_request(
            Some("127.0.0.1:20128"),
            &target,
            loopback,
            Some(remote_peer)
        ));
        assert!(!validate_callback_request(
            Some("127.0.0.1:20129"),
            &target,
            loopback,
            Some(local_peer)
        ));

        for invalid_target in [
            "/elsewhere?state=opaque",
            "https://127.0.0.1:20128/oauth/callback?state=opaque",
            "http://127.0.0.1:20129/oauth/callback?state=opaque",
        ] {
            let target: axum::http::Uri = invalid_target.parse().unwrap();
            assert!(!validate_callback_request(
                Some("127.0.0.1:20128"),
                &target,
                loopback,
                Some(local_peer)
            ));
        }
    }

    #[test]
    fn remote_https_callback_keeps_configured_proxy_compatibility() {
        let redirect = "https://auth.example.test/oauth/callback";
        let target: axum::http::Uri = "https://auth.example.test/oauth/callback?state=opaque"
            .parse()
            .unwrap();
        let remote_peer = "203.0.113.9:45678".parse().unwrap();
        assert!(validate_callback_request(
            Some("auth.example.test"),
            &target,
            redirect,
            Some(remote_peer)
        ));
        assert!(!validate_callback_request(
            Some("user@auth.example.test"),
            &target,
            redirect,
            Some(remote_peer)
        ));
    }

    #[test]
    fn callback_parser_rejects_duplicates_missing_state_and_mixed_results() {
        assert!(
            parse_callback_query(Some("state=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa&code=x&code=y"))
                .is_err()
        );
        assert!(parse_callback_query(Some("code=x")).is_err());
        assert!(
            parse_callback_query(Some(
                "state=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa&code=x&error=denied"
            ))
            .is_err()
        );
        assert!(
            parse_callback_query(Some(
                "state=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa&code=x&unexpected=y"
            ))
            .is_err()
        );
    }

    #[test]
    fn authorization_url_uses_pkce_s256_and_rejects_reserved_query_parameters() {
        let config = OAuthConfig {
            authorization_url: Some("https://auth.example.test/authorize?tenant=demo".to_owned()),
            token_url: Some("https://auth.example.test/token".to_owned()),
            client_id: Some("client-1".to_owned()),
            redirect_uri: Some("http://127.0.0.1:20128/oauth/callback".to_owned()),
            scope: Some("read write".to_owned()),
            ..OAuthConfig::default()
        };
        let url = Url::parse(
            &build_authorization_url(&config, "a".repeat(32).as_str(), "challenge").unwrap(),
        )
        .unwrap();
        assert_eq!(
            url.query_pairs().find(|(k, _)| k == "state").unwrap().1,
            "a".repeat(32)
        );
        assert_eq!(
            url.query_pairs()
                .find(|(k, _)| k == "code_challenge_method")
                .unwrap()
                .1,
            "S256"
        );
        assert_eq!(
            url.query_pairs().find(|(k, _)| k == "tenant").unwrap().1,
            "demo"
        );

        let mut invalid = config;
        invalid.authorization_url =
            Some("https://auth.example.test/authorize?state=attacker".to_owned());
        assert!(build_authorization_url(&invalid, "a".repeat(32).as_str(), "challenge").is_err());
    }
}
