use crate::quota::QuotaStatus;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ApiFormat {
    #[default]
    OpenAi,
    Anthropic,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    #[default]
    Subscription,
    Cheap,
    Free,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AccountSelection {
    #[default]
    RoundRobin,
    Priority,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ComboStrategy {
    #[default]
    Sequential,
    RoundRobin,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PonytailMode {
    #[default]
    Off,
    Lite,
    Full,
    Ultra,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ModelMapping {
    pub alias: String,
    pub upstream: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ComboTarget {
    pub provider_id: String,
    pub model_alias: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ModelCombo {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub strategy: ComboStrategy,
    pub targets: Vec<ComboTarget>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ComboInput {
    pub name: String,
    #[serde(default)]
    pub strategy: ComboStrategy,
    pub targets: Vec<ComboTarget>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct OAuthConfig {
    pub authorization_url: Option<String>,
    pub access_token: Option<String>,
    pub refresh_token: Option<String>,
    pub token_url: Option<String>,
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub redirect_uri: Option<String>,
    pub scope: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct CredentialAccount {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub priority: i32,
    pub api_key: Option<String>,
    pub oauth: Option<OAuthConfig>,
}

impl Default for CredentialAccount {
    fn default() -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            name: "Account".to_owned(),
            enabled: true,
            priority: 0,
            api_key: None,
            oauth: None,
        }
    }
}

impl CredentialAccount {
    pub fn legacy(api_key: Option<String>, oauth: Option<OAuthConfig>) -> Self {
        Self {
            id: "default".to_owned(),
            name: "Default account".to_owned(),
            enabled: true,
            priority: 0,
            api_key,
            oauth,
        }
    }

    pub fn has_credentials(&self) -> bool {
        self.api_key.as_deref().is_some_and(|v| !v.is_empty())
            || self.oauth.as_ref().is_some_and(|oauth| {
                oauth.access_token.as_deref().is_some_and(|v| !v.is_empty())
                    || oauth
                        .refresh_token
                        .as_deref()
                        .is_some_and(|v| !v.is_empty())
                    || oauth
                        .authorization_url
                        .as_deref()
                        .is_some_and(|v| !v.trim().is_empty())
            })
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Provider {
    pub id: String,
    pub name: String,
    pub base_url: String,
    #[serde(default)]
    pub format: ApiFormat,
    #[serde(default)]
    pub tier: Tier,
    #[serde(default)]
    pub priority: i32,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub models: Vec<ModelMapping>,
    // Kept for old config files and callers; new multi-account configs use `accounts`.
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub oauth: Option<OAuthConfig>,
    #[serde(default)]
    pub accounts: Vec<CredentialAccount>,
    #[serde(default)]
    pub account_selection: AccountSelection,
    #[serde(default)]
    pub monthly_budget_usd: Option<f64>,
}

impl Provider {
    pub fn credential_accounts(&self) -> Vec<CredentialAccount> {
        if self.accounts.is_empty() {
            vec![CredentialAccount::legacy(
                self.api_key.clone(),
                self.oauth.clone(),
            )]
        } else {
            self.accounts.clone()
        }
    }

    pub fn materialize_legacy_account(&mut self) {
        if self.accounts.is_empty() {
            self.accounts.push(CredentialAccount::legacy(
                self.api_key.take(),
                self.oauth.take(),
            ));
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize)]
pub struct ProviderInput {
    pub name: String,
    pub base_url: String,
    #[serde(default)]
    pub format: ApiFormat,
    #[serde(default)]
    pub tier: Tier,
    #[serde(default)]
    pub priority: i32,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub models: Vec<ModelMapping>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub oauth: Option<OAuthConfig>,
    #[serde(default)]
    pub accounts: Vec<CredentialAccount>,
    #[serde(default)]
    pub account_selection: AccountSelection,
}

impl ProviderInput {
    pub fn into_provider(self) -> Provider {
        let accounts = self.accounts;
        let (api_key, oauth) = if accounts.is_empty() {
            (
                self.api_key.filter(|v| !v.trim().is_empty()),
                self.oauth.filter(oauth_has_configuration),
            )
        } else {
            (None, None)
        };
        Provider {
            id: Uuid::new_v4().to_string(),
            name: self.name.trim().to_owned(),
            base_url: self.base_url.trim().trim_end_matches('/').to_owned(),
            format: self.format,
            tier: self.tier,
            priority: self.priority,
            enabled: self.enabled,
            models: self.models,
            api_key,
            oauth,
            accounts,
            account_selection: self.account_selection,
            monthly_budget_usd: None,
        }
    }
}

fn oauth_has_configuration(v: &OAuthConfig) -> bool {
    v.access_token.as_deref().is_some_and(|s| !s.is_empty())
        || v.refresh_token.as_deref().is_some_and(|s| !s.is_empty())
        || v.authorization_url
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        || v.token_url.as_deref().is_some_and(|s| !s.trim().is_empty())
        || v.client_id.as_deref().is_some_and(|s| !s.trim().is_empty())
        || v.client_secret
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        || v.redirect_uri
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        || v.scope.as_deref().is_some_and(|s| !s.trim().is_empty())
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct AppConfig {
    pub providers: Vec<Provider>,
    #[serde(default)]
    pub combos: Vec<ModelCombo>,
    #[serde(default)]
    pub alert_webhook_url: Option<String>,
    #[serde(default)]
    pub monthly_budget_usd: Option<f64>,
    #[serde(default)]
    pub client_api_keys: Vec<ClientApiKey>,
    #[serde(default)]
    pub require_api_key: bool,
    pub compact_tool_output: bool,
    #[serde(default = "default_true")]
    pub command_aware_tool_output: bool,
    #[serde(default)]
    pub caveman_enabled: bool,
    #[serde(default)]
    pub ponytail_mode: PonytailMode,
    #[serde(default)]
    pub headroom_url: Option<String>,
    pub max_attempts: usize,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            providers: Vec::new(),
            combos: Vec::new(),
            alert_webhook_url: None,
            monthly_budget_usd: None,
            client_api_keys: Vec::new(),
            require_api_key: false,
            // 9Router keeps RTK on by default; the dashboard can turn it off.
            compact_tool_output: true,
            command_aware_tool_output: true,
            caveman_enabled: false,
            ponytail_mode: PonytailMode::Off,
            headroom_url: None,
            max_attempts: 4,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct AccountSummary {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub priority: i32,
    pub has_api_key: bool,
    pub oauth_enabled: bool,
    pub oauth_configured: bool,
    pub cooldown_remaining_seconds: Option<u64>,
    pub consecutive_failures: u32,
}

impl From<&CredentialAccount> for AccountSummary {
    fn from(account: &CredentialAccount) -> Self {
        Self {
            id: account.id.clone(),
            name: account.name.clone(),
            enabled: account.enabled,
            priority: account.priority,
            has_api_key: account.api_key.as_deref().is_some_and(|v| !v.is_empty()),
            oauth_enabled: account.oauth.as_ref().is_some_and(|oauth| {
                oauth.access_token.as_deref().is_some_and(|v| !v.is_empty())
                    || oauth
                        .refresh_token
                        .as_deref()
                        .is_some_and(|v| !v.is_empty())
            }),
            oauth_configured: account.oauth.as_ref().is_some_and(|oauth| {
                oauth
                    .authorization_url
                    .as_deref()
                    .is_some_and(|v| !v.trim().is_empty())
                    && oauth
                        .token_url
                        .as_deref()
                        .is_some_and(|v| !v.trim().is_empty())
                    && oauth
                        .client_id
                        .as_deref()
                        .is_some_and(|v| !v.trim().is_empty())
                    && oauth
                        .redirect_uri
                        .as_deref()
                        .is_some_and(|v| !v.trim().is_empty())
            }),
            cooldown_remaining_seconds: None,
            consecutive_failures: 0,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct ProviderSummary {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub format: ApiFormat,
    pub tier: Tier,
    pub priority: i32,
    pub enabled: bool,
    pub models: Vec<ModelMapping>,
    pub has_api_key: bool,
    pub oauth_enabled: bool,
    pub oauth_configured: bool,
    pub accounts: Vec<AccountSummary>,
    pub account_selection: AccountSelection,
    pub cooldown_remaining_seconds: Option<u64>,
    pub consecutive_failures: u32,
    pub quota_status: Option<QuotaStatus>,
}

impl From<&Provider> for ProviderSummary {
    fn from(p: &Provider) -> Self {
        let credential_accounts = p.credential_accounts();
        Self {
            id: p.id.clone(),
            name: p.name.clone(),
            base_url: p.base_url.clone(),
            format: p.format,
            tier: p.tier,
            priority: p.priority,
            enabled: p.enabled,
            models: p.models.clone(),
            has_api_key: credential_accounts
                .iter()
                .any(|account| account.api_key.as_deref().is_some_and(|v| !v.is_empty())),
            oauth_enabled: credential_accounts.iter().any(|account| {
                account.oauth.as_ref().is_some_and(|o| {
                    o.access_token.as_deref().is_some_and(|v| !v.is_empty())
                        || o.refresh_token.as_deref().is_some_and(|v| !v.is_empty())
                })
            }),
            oauth_configured: credential_accounts.iter().any(|account| {
                account.oauth.as_ref().is_some_and(|o| {
                    o.authorization_url
                        .as_deref()
                        .is_some_and(|v| !v.trim().is_empty())
                        && o.token_url.as_deref().is_some_and(|v| !v.trim().is_empty())
                        && o.client_id.as_deref().is_some_and(|v| !v.trim().is_empty())
                        && o.redirect_uri
                            .as_deref()
                            .is_some_and(|v| !v.trim().is_empty())
                })
            }),
            accounts: credential_accounts
                .iter()
                .map(AccountSummary::from)
                .collect(),
            account_selection: p.account_selection,
            cooldown_remaining_seconds: None,
            consecutive_failures: 0,
            quota_status: None,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct AccountInput {
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub priority: i32,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub oauth: Option<OAuthConfig>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct AccountSelectionInput {
    pub selection: AccountSelection,
}

#[derive(Clone, Debug, Deserialize)]
pub struct SettingsInput {
    pub compact_tool_output: bool,
    #[serde(default)]
    pub command_aware_tool_output: Option<bool>,
    #[serde(default)]
    pub caveman_enabled: bool,
    #[serde(default)]
    pub ponytail_mode: PonytailMode,
    #[serde(default)]
    pub headroom_url: Option<String>,
    pub max_attempts: usize,
}

/// Headroom is a local/external compression proxy. Remote targets must use HTTPS;
/// plain HTTP is accepted only for loopback hosts so a typo cannot leak prompts.
pub fn validate_headroom_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Headroom URL cannot be empty".to_owned());
    }
    let url = url::Url::parse(trimmed).map_err(|_| "Headroom URL is not a valid URL".to_owned())?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Headroom URL must not contain credentials".to_owned());
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("Headroom URL must not contain a query or fragment".to_owned());
    }
    let loopback = match url.host() {
        Some(url::Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    };
    match url.scheme() {
        "https" => {}
        "http" if loopback => {}
        "http" => {
            return Err("Headroom URL must use HTTPS unless it points at loopback".to_owned());
        }
        _ => return Err("Headroom URL must use http or https".to_owned()),
    }
    Ok(trimmed.trim_end_matches('/').to_owned())
}

#[derive(Clone, Debug, Deserialize)]
pub struct BudgetInput {
    #[serde(deserialize_with = "Option::deserialize")]
    pub monthly_budget_usd: Option<f64>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ProviderBudgetInput {
    #[serde(deserialize_with = "Option::deserialize")]
    pub monthly_budget_usd: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ClientApiKey {
    pub id: String,
    pub name: String,
    pub prefix: String,
    pub key_hash: String,
    pub enabled: bool,
    pub created_at: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_config_defaults_command_aware_cleanup_and_accounts() {
        let config: AppConfig = serde_json::from_str(
            r#"{"providers":[{"id":"old","name":"Old","base_url":"https://example.test/v1","api_key":"old-secret"}],"compact_tool_output":true,"max_attempts":4}"#,
        )
        .unwrap();
        assert!(config.compact_tool_output);
        assert!(config.command_aware_tool_output);
        assert!(!config.caveman_enabled);
        assert_eq!(config.ponytail_mode, PonytailMode::Off);
        assert_eq!(config.headroom_url, None);
        assert!(config.combos.is_empty());
        assert!(config.client_api_keys.is_empty());
        assert!(!config.require_api_key);
        assert_eq!(config.monthly_budget_usd, None);
        assert_eq!(config.alert_webhook_url, None);
        let accounts = config.providers[0].credential_accounts();
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].id, "default");
        assert_eq!(accounts[0].api_key.as_deref(), Some("old-secret"));
        assert_eq!(
            config.providers[0].account_selection,
            AccountSelection::RoundRobin
        );
    }

    #[test]
    fn legacy_combos_and_api_inputs_default_to_sequential_strategy() {
        let combo: ModelCombo = serde_json::from_str(
            r#"{"id":"old-combo","name":"old","targets":[{"provider_id":"p","model_alias":"m"}]}"#,
        )
        .unwrap();
        let input: ComboInput = serde_json::from_str(
            r#"{"name":"new","targets":[{"provider_id":"p","model_alias":"m"}]}"#,
        )
        .unwrap();

        assert_eq!(combo.strategy, ComboStrategy::Sequential);
        assert_eq!(input.strategy, ComboStrategy::Sequential);
    }

    #[test]
    fn legacy_settings_request_leaves_new_options_unspecified() {
        let input: SettingsInput =
            serde_json::from_str(r#"{"compact_tool_output":true,"max_attempts":4}"#).unwrap();
        assert_eq!(input.command_aware_tool_output, None);
        assert!(!input.caveman_enabled);
        assert_eq!(input.ponytail_mode, PonytailMode::Off);
        assert_eq!(input.headroom_url, None);
    }

    #[test]
    fn settings_accept_named_ponytail_modes_and_headroom_urls() {
        let input: SettingsInput = serde_json::from_str(
            r#"{"compact_tool_output":true,"max_attempts":4,"caveman_enabled":true,"ponytail_mode":"ultra","headroom_url":"http://127.0.0.1:8787"}"#,
        )
        .unwrap();
        assert!(input.caveman_enabled);
        assert_eq!(input.ponytail_mode, PonytailMode::Ultra);
        assert_eq!(
            validate_headroom_url(input.headroom_url.as_deref().unwrap()).unwrap(),
            "http://127.0.0.1:8787"
        );
    }

    #[test]
    fn headroom_url_rejects_remote_http_credentials_and_query() {
        assert!(validate_headroom_url("http://headroom:8787").is_err());
        assert!(validate_headroom_url("https://user:pass@headroom.example").is_err());
        assert!(validate_headroom_url("https://headroom.example?token=1").is_err());
        assert!(validate_headroom_url("ftp://headroom.example").is_err());
        assert_eq!(
            validate_headroom_url("https://headroom.example/proxy/").unwrap(),
            "https://headroom.example/proxy"
        );
    }

    #[test]
    fn provider_summary_never_serializes_credentials() {
        let provider: Provider = serde_json::from_str(
            r#"{"id":"p","name":"P","base_url":"https://example.test","accounts":[{"id":"a","name":"A","api_key":"account-secret","oauth":{"access_token":"oauth-secret","client_secret":"client-secret"}}]}"#,
        )
        .unwrap();
        let summary = serde_json::to_string(&ProviderSummary::from(&provider)).unwrap();
        assert!(summary.contains("has_api_key"));
        assert!(!summary.contains("account-secret"));
        assert!(!summary.contains("oauth-secret"));
        assert!(!summary.contains("client-secret"));
    }
}
