use crate::config::OAuthConfig;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};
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

pub fn validate_callback_host(host_header: Option<&str>, redirect_uri: &str) -> bool {
    let Some(host_header) = host_header else {
        return false;
    };
    let Ok(expected) = validate_redirect_uri(redirect_uri) else {
        return false;
    };
    let Ok(actual) = Url::parse(&format!("{}://{host_header}", expected.scheme())) else {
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
        assert!(validate_redirect_uri(redirect).is_ok());
        assert!(validate_callback_host(Some("127.0.0.1:20128"), redirect));
        assert!(!validate_callback_host(Some("127.0.0.1:20129"), redirect));
        assert!(validate_callback_host(
            Some("auth.example.test"),
            "https://auth.example.test/oauth/callback"
        ));
        assert!(validate_redirect_uri("https://example.test/elsewhere").is_err());
        assert!(validate_redirect_uri("http://example.test/oauth/callback").is_err());
        assert!(
            validate_redirect_uri("http://127.0.0.1/oauth/callback?next=https://evil.test")
                .is_err()
        );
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
