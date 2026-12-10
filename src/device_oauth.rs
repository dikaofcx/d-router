use crate::{config::OAuthConfig, oauth::validate_endpoint};
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::{RequestBuilder, header};
use serde_json::{Map, Value};
use std::time::{Duration, Instant};

pub const MAX_DEVICE_FLOW_TTL: Duration = Duration::from_secs(30 * 60);
pub const MAX_DEVICE_POLL_INTERVAL: Duration = Duration::from_secs(60);
pub const DEVICE_POLL_SLOW_DOWN: Duration = Duration::from_secs(5);
pub const MAX_DEVICE_FLOW_POLLS: u16 = 600;
const MAX_DEVICE_CODE_BYTES: usize = 4096;
const MAX_USER_CODE_BYTES: usize = 128;
const MAX_VERIFICATION_URI_BYTES: usize = 2048;
const MAX_OAUTH_ERROR_BYTES: usize = 16 * 1024;

pub struct DeviceAuthorizationResponse {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub verification_uri_complete: Option<String>,
    pub expires_in: Duration,
    pub interval: Duration,
}

#[derive(Clone)]
pub struct PendingDeviceOAuth {
    pub provider_id: String,
    pub account_id: String,
    pub config: OAuthConfig,
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub verification_uri_complete: Option<String>,
    pub expires_at: Instant,
    pub interval: Duration,
    pub next_poll_at: Instant,
    pub polls: u16,
    pub polling: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DevicePollError {
    AuthorizationPending,
    SlowDown,
    AccessDenied,
    ExpiredToken,
    Transient,
    Terminal,
}

pub fn build_device_authorization_request(
    request: RequestBuilder,
    config: &OAuthConfig,
) -> Result<RequestBuilder, String> {
    let client_id = config
        .client_id
        .as_deref()
        .filter(|value| !value.is_empty())
        .ok_or("OAuth client ID is required for device authorization")?;
    validate_field(client_id)?;

    let mut fields = vec![("client_id".to_owned(), client_id.to_owned())];
    if let Some(scope) = config
        .scope
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        validate_field(scope)?;
        fields.push(("scope".to_owned(), scope.trim().to_owned()));
    }
    let secret = config
        .client_secret
        .as_deref()
        .filter(|value| !value.is_empty());
    let mut request = request;
    match config.token_request_encoding {
        crate::config::TokenRequestEncoding::Form => {
            if let Some(secret) = secret {
                validate_field(secret)?;
                fields.push(("client_secret".to_owned(), secret.to_owned()));
            }
            Ok(request.form(&fields))
        }
        crate::config::TokenRequestEncoding::Basic => {
            let secret =
                secret.ok_or("OAuth Basic device authorization requires a client secret")?;
            validate_field(secret)?;
            let credentials = format!(
                "{}:{}",
                form_encode_component(client_id),
                form_encode_component(secret)
            );
            request = request.header(
                header::AUTHORIZATION,
                format!("Basic {}", STANDARD.encode(credentials)),
            );
            Ok(request.form(&fields))
        }
        crate::config::TokenRequestEncoding::Json => {
            if let Some(secret) = secret {
                validate_field(secret)?;
                fields.push(("client_secret".to_owned(), secret.to_owned()));
            }
            let body: Map<String, Value> = fields
                .into_iter()
                .map(|(key, value)| (key, Value::String(value)))
                .collect();
            Ok(request.json(&body))
        }
        crate::config::TokenRequestEncoding::PublicClient => {
            if secret.is_some() {
                return Err("Public-client OAuth cannot use a client secret".to_owned());
            }
            Ok(request.form(&fields))
        }
    }
}

fn validate_field(value: &str) -> Result<(), String> {
    if value.is_empty() || value.len() > 16_384 || value.chars().any(char::is_control) {
        return Err("OAuth device authorization fields are invalid".to_owned());
    }
    Ok(())
}

fn form_encode_component(value: &str) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .append_pair("v", value)
        .finish()
        .strip_prefix("v=")
        .unwrap_or_default()
        .to_owned()
}

pub fn parse_device_authorization_response(
    body: &Value,
) -> Result<DeviceAuthorizationResponse, String> {
    let device_code = bounded_string(body, "device_code", MAX_DEVICE_CODE_BYTES)?;
    let user_code = bounded_string(body, "user_code", MAX_USER_CODE_BYTES)?;
    let verification_uri = bounded_string(body, "verification_uri", MAX_VERIFICATION_URI_BYTES)?;
    validate_verification_uri(&verification_uri)?;
    let verification_uri_complete = body
        .get("verification_uri_complete")
        .and_then(Value::as_str)
        .map(str::to_owned);
    if let Some(uri) = verification_uri_complete.as_deref() {
        if uri.is_empty()
            || uri.len() > MAX_VERIFICATION_URI_BYTES
            || uri.chars().any(char::is_control)
        {
            return Err("OAuth verification URL is invalid".to_owned());
        }
        validate_verification_uri(uri)?;
    }
    let expires_in = body
        .get("expires_in")
        .and_then(Value::as_u64)
        .filter(|value| (1..=MAX_DEVICE_FLOW_TTL.as_secs()).contains(value))
        .ok_or("OAuth device-flow expiry is missing or exceeds the configured limit")?;
    let interval = match body.get("interval") {
        None => Duration::from_secs(5),
        Some(value) => Duration::from_secs(
            value
                .as_u64()
                .filter(|seconds| (1..=MAX_DEVICE_POLL_INTERVAL.as_secs()).contains(seconds))
                .ok_or("OAuth device-flow polling interval is invalid")?,
        ),
    };
    Ok(DeviceAuthorizationResponse {
        device_code,
        user_code,
        verification_uri,
        verification_uri_complete,
        expires_in: Duration::from_secs(expires_in),
        interval,
    })
}

fn bounded_string(body: &Value, key: &str, max: usize) -> Result<String, String> {
    let value = body
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| {
            !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
        })
        .ok_or_else(|| format!("OAuth device authorization response has invalid {key}"))?;
    Ok(value.to_owned())
}

fn validate_verification_uri(value: &str) -> Result<(), String> {
    let parsed = validate_endpoint(value)?;
    if parsed.query().is_some() && parsed.scheme() == "http" {
        return Err(
            "OAuth verification URL must use HTTPS unless it is a loopback URL without a query"
                .to_owned(),
        );
    }
    Ok(())
}

impl PendingDeviceOAuth {
    pub fn from_authorization(
        provider_id: String,
        account_id: String,
        config: OAuthConfig,
        response: DeviceAuthorizationResponse,
        now: Instant,
    ) -> Self {
        Self {
            provider_id,
            account_id,
            config,
            device_code: response.device_code,
            user_code: response.user_code,
            verification_uri: response.verification_uri,
            verification_uri_complete: response.verification_uri_complete,
            expires_at: now + response.expires_in,
            interval: response.interval,
            next_poll_at: now + response.interval,
            polls: 0,
            polling: false,
        }
    }

    pub fn seconds_until_poll(&self, now: Instant) -> u64 {
        self.next_poll_at
            .saturating_duration_since(now)
            .as_secs()
            .saturating_add(u64::from(
                self.next_poll_at > now && self.next_poll_at.duration_since(now).subsec_nanos() > 0,
            ))
    }

    pub fn is_expired(&self, now: Instant) -> bool {
        now >= self.expires_at || self.polls >= MAX_DEVICE_FLOW_POLLS
    }

    pub fn poll_due(&self, now: Instant) -> bool {
        !self.polling && !self.is_expired(now) && now >= self.next_poll_at
    }

    pub fn begin_poll(&mut self, now: Instant) -> bool {
        if !self.poll_due(now) {
            return false;
        }
        self.polls = self.polls.saturating_add(1);
        self.polling = true;
        true
    }

    pub fn schedule_next_poll(&mut self, now: Instant, slow_down: bool) -> Option<u64> {
        if now >= self.expires_at || self.polls >= MAX_DEVICE_FLOW_POLLS {
            self.polling = false;
            return None;
        }
        if slow_down {
            self.interval = (self.interval + DEVICE_POLL_SLOW_DOWN).min(MAX_DEVICE_POLL_INTERVAL);
        }
        self.next_poll_at = now + self.interval;
        self.polling = false;
        Some(self.interval.as_secs())
    }
}

pub fn classify_device_poll_error(status: u16, body: &[u8]) -> DevicePollError {
    if matches!(status, 408 | 425 | 429 | 500..=599) {
        return DevicePollError::Transient;
    }
    if body.len() > MAX_OAUTH_ERROR_BYTES {
        return DevicePollError::Terminal;
    }
    let Ok(value) = serde_json::from_slice::<Value>(body) else {
        return DevicePollError::Terminal;
    };
    match value
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or_default()
    {
        "authorization_pending" => DevicePollError::AuthorizationPending,
        "slow_down" => DevicePollError::SlowDown,
        "access_denied" => DevicePollError::AccessDenied,
        "expired_token" => DevicePollError::ExpiredToken,
        "temporarily_unavailable" | "server_error" => DevicePollError::Transient,
        _ => DevicePollError::Terminal,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::TokenRequestEncoding;
    use serde_json::json;

    fn valid_response() -> Value {
        json!({
            "device_code": "opaque-device-code",
            "user_code": "ABCD-EFGH",
            "verification_uri": "https://auth.example.test/device",
            "verification_uri_complete": "https://auth.example.test/device?user_code=ABCD-EFGH",
            "expires_in": 900,
            "interval": 5
        })
    }

    #[test]
    fn validates_device_authorization_payload_and_applies_rfc_default_interval() {
        let parsed = parse_device_authorization_response(&valid_response()).unwrap();
        assert_eq!(parsed.device_code, "opaque-device-code");
        assert_eq!(parsed.user_code, "ABCD-EFGH");
        assert_eq!(parsed.expires_in, Duration::from_secs(900));
        assert_eq!(parsed.interval, Duration::from_secs(5));

        let mut body = valid_response();
        body.as_object_mut().unwrap().remove("interval");
        assert_eq!(
            parse_device_authorization_response(&body).unwrap().interval,
            Duration::from_secs(5)
        );
    }

    #[test]
    fn rejects_malformed_or_unbounded_device_authorization_payloads() {
        let cases = [
            json!({"user_code":"U","verification_uri":"https://auth.example.test/device","expires_in":30}),
            json!({"device_code":"d","user_code":"U","verification_uri":"http://auth.example.test/device","expires_in":30}),
            json!({"device_code":"d","user_code":"U","verification_uri":"https://user:pass@auth.example.test/device","expires_in":30}),
            json!({"device_code":"d","user_code":"U","verification_uri":"https://auth.example.test/device#fragment","expires_in":30}),
            json!({"device_code":"d","user_code":"U","verification_uri":"https://auth.example.test/device","expires_in":0}),
            json!({"device_code":"d","user_code":"U","verification_uri":"https://auth.example.test/device","expires_in":1801}),
            json!({"device_code":"d","user_code":"U","verification_uri":"https://auth.example.test/device","expires_in":30,"interval":0}),
            json!({"device_code":"d","user_code":"U","verification_uri":"https://auth.example.test/device","expires_in":30,"interval":61}),
            json!({"device_code":"d","user_code":"U\nX","verification_uri":"https://auth.example.test/device","expires_in":30}),
        ];
        for body in cases {
            assert!(
                parse_device_authorization_response(&body).is_err(),
                "{body}"
            );
        }
        let mut too_long = valid_response();
        too_long["device_code"] = Value::String("d".repeat(MAX_DEVICE_CODE_BYTES + 1));
        assert!(parse_device_authorization_response(&too_long).is_err());
    }

    #[test]
    fn device_request_obeys_public_form_basic_and_json_client_authentication() {
        let config = OAuthConfig {
            client_id: Some("client id".into()),
            scope: Some("read write".into()),
            token_request_encoding: TokenRequestEncoding::PublicClient,
            ..OAuthConfig::default()
        };
        let request = build_device_authorization_request(
            reqwest::Client::new().post("https://auth.example.test/device"),
            &config,
        )
        .unwrap()
        .build()
        .unwrap();
        let fields: Vec<_> =
            url::form_urlencoded::parse(request.body().and_then(reqwest::Body::as_bytes).unwrap())
                .collect();
        assert!(
            fields
                .iter()
                .any(|(key, value)| key == "client_id" && value == "client id")
        );
        assert!(
            fields
                .iter()
                .any(|(key, value)| key == "scope" && value == "read write")
        );
        assert!(request.headers().get(header::AUTHORIZATION).is_none());

        let json_config = OAuthConfig {
            client_id: Some("client".into()),
            client_secret: Some("secret".into()),
            token_request_encoding: TokenRequestEncoding::Json,
            ..OAuthConfig::default()
        };
        let json_request = build_device_authorization_request(
            reqwest::Client::new().post("https://auth.example.test/device"),
            &json_config,
        )
        .unwrap()
        .build()
        .unwrap();
        let json_body: Value = serde_json::from_slice(
            json_request
                .body()
                .and_then(reqwest::Body::as_bytes)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(json_body["client_secret"], "secret");

        let basic_config = OAuthConfig {
            client_id: Some("client".into()),
            client_secret: Some("secret".into()),
            token_request_encoding: TokenRequestEncoding::Basic,
            ..OAuthConfig::default()
        };
        let basic_request = build_device_authorization_request(
            reqwest::Client::new().post("https://auth.example.test/device"),
            &basic_config,
        )
        .unwrap()
        .build()
        .unwrap();
        assert!(basic_request.headers().contains_key(header::AUTHORIZATION));
        let body = basic_request
            .body()
            .and_then(reqwest::Body::as_bytes)
            .unwrap();
        let fields: Vec<_> = url::form_urlencoded::parse(body).collect();
        assert!(
            fields
                .iter()
                .any(|(key, value)| key == "client_id" && value == "client")
        );
        assert!(!String::from_utf8_lossy(body).contains("secret"));

        assert!(
            build_device_authorization_request(
                reqwest::Client::new().post("https://auth.example.test/device"),
                &OAuthConfig {
                    client_id: Some("client".into()),
                    client_secret: Some("secret".into()),
                    token_request_encoding: TokenRequestEncoding::PublicClient,
                    ..OAuthConfig::default()
                }
            )
            .is_err()
        );
    }

    #[test]
    fn device_poll_state_enforces_interval_slow_down_ttl_and_attempt_cap() {
        let start = Instant::now();
        let response = parse_device_authorization_response(&valid_response()).unwrap();
        let mut flow = PendingDeviceOAuth::from_authorization(
            "provider".into(),
            "account".into(),
            OAuthConfig::default(),
            response,
            start,
        );
        assert!(!flow.poll_due(start));
        assert_eq!(flow.seconds_until_poll(start), 5);
        assert!(flow.poll_due(start + Duration::from_secs(5)));
        assert!(flow.begin_poll(start + Duration::from_secs(5)));
        assert_eq!(flow.polls, 1);
        assert!(!flow.begin_poll(start + Duration::from_secs(6)));
        assert_eq!(
            flow.schedule_next_poll(start + Duration::from_secs(5), true),
            Some(10)
        );
        assert!(!flow.polling);
        assert_eq!(flow.interval, Duration::from_secs(10));
        assert_eq!(flow.seconds_until_poll(start + Duration::from_secs(5)), 10);
        assert!(flow.is_expired(start + Duration::from_secs(900)));
        flow.polls = MAX_DEVICE_FLOW_POLLS - 1;
        flow.next_poll_at = start;
        assert!(flow.begin_poll(start));
        assert_eq!(flow.polls, MAX_DEVICE_FLOW_POLLS);
        assert!(flow.is_expired(start));
        assert!(flow.schedule_next_poll(start, false).is_none());
    }

    #[test]
    fn classifies_standard_device_poll_outcomes_without_exposing_provider_text() {
        for (error, expected) in [
            (
                "authorization_pending",
                DevicePollError::AuthorizationPending,
            ),
            ("slow_down", DevicePollError::SlowDown),
            ("access_denied", DevicePollError::AccessDenied),
            ("expired_token", DevicePollError::ExpiredToken),
            ("temporarily_unavailable", DevicePollError::Transient),
            ("invalid_client", DevicePollError::Terminal),
        ] {
            let body = format!(r#"{{"error":"{error}","error_description":"private"}}"#);
            assert_eq!(classify_device_poll_error(400, body.as_bytes()), expected);
        }
        assert_eq!(
            classify_device_poll_error(429, b"{}"),
            DevicePollError::Transient
        );
        assert_eq!(
            classify_device_poll_error(503, b"{}"),
            DevicePollError::Transient
        );
        assert_eq!(
            classify_device_poll_error(400, &vec![b'x'; MAX_OAUTH_ERROR_BYTES + 1]),
            DevicePollError::Terminal
        );
    }
}
