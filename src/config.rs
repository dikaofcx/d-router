use crate::quota::QuotaStatusView;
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

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum AuthMode {
    ApiKey,
    #[serde(rename = "oauth")]
    OAuth,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AuthPlacement {
    #[default]
    Default,
    Bearer,
    RawAuthorization,
    ApiKey,
    XApiKey,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct AuthCapability {
    #[serde(default)]
    pub modes: Vec<AuthMode>,
    #[serde(default)]
    pub placement: AuthPlacement,
}

impl AuthCapability {
    pub fn validate(&self) -> Result<(), String> {
        let mut seen = std::collections::HashSet::new();
        if self.modes.iter().any(|mode| !seen.insert(*mode)) {
            return Err("Auth modes must be unique and ordered".to_owned());
        }
        if self.modes.is_empty() && self.placement != AuthPlacement::Default {
            return Err("A no-auth descriptor must use the default placement".to_owned());
        }
        Ok(())
    }

    pub fn validate_account(&self, account: &CredentialAccount) -> Result<(), String> {
        self.validate()?;
        let has_key = account
            .api_key
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty());
        let has_oauth = account
            .oauth
            .as_ref()
            .is_some_and(OAuthConfig::has_configuration);
        if self.modes.is_empty() && (has_key || has_oauth) {
            return Err("A no-auth provider cannot store credentials".to_owned());
        }
        if has_key && !self.modes.contains(&AuthMode::ApiKey) {
            return Err(
                "An account has an api_key credential but the auth descriptor disallows api_key"
                    .to_owned(),
            );
        }
        if has_oauth && !self.modes.contains(&AuthMode::OAuth) {
            return Err(
                "An account has an OAuth credential but the auth descriptor disallows oauth"
                    .to_owned(),
            );
        }
        Ok(())
    }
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
    Smart,
    Strict,
    Fusion,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ModelCapability {
    Tools,
    Streaming,
    StructuredOutput,
    Embeddings,
    Images,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ModelMapping {
    pub alias: String,
    pub upstream: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<Vec<ModelCapability>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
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

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TokenRequestEncoding {
    #[default]
    Form,
    Basic,
    Json,
    PublicClient,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum OAuthRefreshStatus {
    Transient {
        failures: u8,
        next_retry_at: DateTime<Utc>,
        reason_code: String,
        classifier_version: u8,
    },
    ReauthRequired {
        failed_at: DateTime<Utc>,
        reason_code: String,
        classifier_version: u8,
    },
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
    pub token_request_encoding: TokenRequestEncoding,
    pub refresh_status: Option<OAuthRefreshStatus>,
}

impl OAuthConfig {
    pub fn has_configuration(&self) -> bool {
        self.access_token
            .as_deref()
            .is_some_and(|value| !value.is_empty())
            || self
                .refresh_token
                .as_deref()
                .is_some_and(|value| !value.is_empty())
            || self
                .authorization_url
                .as_deref()
                .is_some_and(|value| !value.trim().is_empty())
            || self
                .token_url
                .as_deref()
                .is_some_and(|value| !value.trim().is_empty())
            || self
                .client_id
                .as_deref()
                .is_some_and(|value| !value.trim().is_empty())
            || self
                .client_secret
                .as_deref()
                .is_some_and(|value| !value.trim().is_empty())
            || self
                .redirect_uri
                .as_deref()
                .is_some_and(|value| !value.trim().is_empty())
            || self
                .scope
                .as_deref()
                .is_some_and(|value| !value.trim().is_empty())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct CredentialAccount {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub priority: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admission_requests_per_minute: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admission_burst: Option<u32>,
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
            admission_requests_per_minute: None,
            admission_burst: None,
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
            admission_requests_per_minute: None,
            admission_burst: None,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<AuthCapability>,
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

    pub fn validate_auth_capability(&self) -> Result<(), String> {
        let Some(auth) = self.auth.as_ref() else {
            return Ok(());
        };
        auth.validate()?;
        for account in self.credential_accounts() {
            auth.validate_account(&account)?;
        }
        Ok(())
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
    #[serde(default)]
    pub auth: Option<AuthCapability>,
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
            auth: self.auth,
            monthly_budget_usd: None,
        }
    }
}

fn oauth_has_configuration(v: &OAuthConfig) -> bool {
    v.has_configuration()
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
    #[serde(default)]
    pub command_aware_tool_output: bool,
    pub max_attempts: usize,
    #[serde(default = "default_request_timeout_seconds")]
    pub request_timeout_seconds: u64,
}

fn default_request_timeout_seconds() -> u64 {
    300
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
            compact_tool_output: false,
            command_aware_tool_output: false,
            max_attempts: 4,
            request_timeout_seconds: default_request_timeout_seconds(),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct AccountSummary {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub priority: i32,
    pub admission_requests_per_minute: Option<u32>,
    pub admission_burst: Option<u32>,
    pub has_api_key: bool,
    pub oauth_enabled: bool,
    pub oauth_configured: bool,
    pub cooldown_remaining_seconds: Option<u64>,
    pub consecutive_failures: u32,
    pub quota_status: Option<QuotaStatusView>,
}

impl From<&CredentialAccount> for AccountSummary {
    fn from(account: &CredentialAccount) -> Self {
        Self {
            id: account.id.clone(),
            name: account.name.clone(),
            enabled: account.enabled,
            priority: account.priority,
            admission_requests_per_minute: account.admission_requests_per_minute,
            admission_burst: account.admission_burst,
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
            quota_status: None,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth: Option<AuthCapability>,
    pub cooldown_remaining_seconds: Option<u64>,
    pub consecutive_failures: u32,
    pub quota_status: Option<QuotaStatusView>,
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
            auth: p.auth.clone(),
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
    pub admission_requests_per_minute: Option<u32>,
    #[serde(default)]
    pub admission_burst: Option<u32>,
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
    pub max_attempts: usize,
    #[serde(default)]
    pub request_timeout_seconds: Option<u64>,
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

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ClientApiAccountRef {
    pub provider_id: String,
    pub account_id: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ClientApiEndpoint {
    ModelsRead,
    ChatCompletions,
    LegacyCompletions,
    Responses,
    AnthropicMessages,
    Embeddings,
    WebSearch,
    WebFetch,
}

impl ClientApiEndpoint {
    pub const ALL: [Self; 8] = [
        Self::ModelsRead,
        Self::ChatCompletions,
        Self::LegacyCompletions,
        Self::Responses,
        Self::AnthropicMessages,
        Self::Embeddings,
        Self::WebSearch,
        Self::WebFetch,
    ];
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ClientApiKey {
    pub id: String,
    pub name: String,
    pub prefix: String,
    pub key_hash: String,
    pub enabled: bool,
    pub created_at: String,
    #[serde(default)]
    pub allowed_models: Vec<String>,
    #[serde(default)]
    pub requests_per_minute: Option<u32>,
    #[serde(default)]
    pub allowed_accounts: Option<Vec<ClientApiAccountRef>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_endpoints: Option<Vec<ClientApiEndpoint>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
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
        assert!(!config.command_aware_tool_output);
        assert!(config.combos.is_empty());
        assert!(config.client_api_keys.is_empty());
        assert!(!config.require_api_key);
        assert_eq!(config.monthly_budget_usd, None);
        assert_eq!(config.alert_webhook_url, None);
        assert_eq!(config.request_timeout_seconds, 300);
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
    fn auth_descriptor_preserves_order_rejects_duplicates_and_supports_no_auth() {
        let descriptor: AuthCapability =
            serde_json::from_str(r#"{"modes":["oauth","api_key"],"placement":"bearer"}"#).unwrap();
        assert_eq!(descriptor.modes, vec![AuthMode::OAuth, AuthMode::ApiKey]);
        assert!(descriptor.validate().is_ok());
        let api_key_bearer = AuthCapability {
            modes: vec![AuthMode::ApiKey],
            placement: AuthPlacement::Bearer,
        };
        assert!(api_key_bearer.validate().is_ok());
        let oauth_api_key_header = AuthCapability {
            modes: vec![AuthMode::OAuth],
            placement: AuthPlacement::XApiKey,
        };
        assert!(oauth_api_key_header.validate().is_ok());
        let duplicate: AuthCapability =
            serde_json::from_str(r#"{"modes":["api_key","api_key"]}"#).unwrap();
        assert!(duplicate.validate().is_err());
        let no_auth: AuthCapability = serde_json::from_str(r#"{"modes":[]}"#).unwrap();
        assert!(no_auth.validate().is_ok());
        assert_eq!(
            serde_json::to_string(&no_auth).unwrap(),
            r#"{"modes":[],"placement":"default"}"#
        );
        let invalid_no_auth = AuthCapability {
            modes: Vec::new(),
            placement: AuthPlacement::Bearer,
        };
        assert!(invalid_no_auth.validate().is_err());
    }

    #[test]
    fn partial_oauth_fields_count_as_oauth_configuration_for_mismatch_checks() {
        let partial_configs = [
            OAuthConfig {
                token_url: Some("https://example.test/token".to_owned()),
                ..OAuthConfig::default()
            },
            OAuthConfig {
                client_id: Some("client-id".to_owned()),
                ..OAuthConfig::default()
            },
            OAuthConfig {
                client_secret: Some("client-secret".to_owned()),
                ..OAuthConfig::default()
            },
            OAuthConfig {
                redirect_uri: Some("http://127.0.0.1/callback".to_owned()),
                ..OAuthConfig::default()
            },
            OAuthConfig {
                scope: Some("chat".to_owned()),
                ..OAuthConfig::default()
            },
        ];
        assert!(partial_configs.iter().all(OAuthConfig::has_configuration));

        let account = CredentialAccount {
            oauth: Some(partial_configs[0].clone()),
            ..CredentialAccount::default()
        };
        let api_key_only = AuthCapability {
            modes: vec![AuthMode::ApiKey],
            placement: AuthPlacement::Bearer,
        };
        assert!(api_key_only.validate_account(&account).is_err());
    }

    #[test]
    fn legacy_client_api_key_without_model_scope_remains_unrestricted() {
        let config: AppConfig = serde_json::from_str(
            r#"{"client_api_keys":[{"id":"legacy","name":"Legacy","prefix":"drk_abc","key_hash":"hash","enabled":true,"created_at":"2026-01-01T00:00:00Z"}]}"#,
        )
        .unwrap();

        assert!(config.client_api_keys[0].allowed_models.is_empty());
        assert_eq!(config.client_api_keys[0].requests_per_minute, None);
        assert_eq!(config.client_api_keys[0].allowed_accounts, None);
        assert_eq!(config.client_api_keys[0].allowed_endpoints, None);
        assert_eq!(config.client_api_keys[0].expires_at, None);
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
    fn model_capabilities_distinguish_legacy_unknown_from_explicit_empty() {
        let legacy: ModelMapping =
            serde_json::from_str(r#"{"alias":"m","upstream":"upstream-m"}"#).unwrap();
        let declared: ModelMapping =
            serde_json::from_str(r#"{"alias":"m","upstream":"upstream-m","capabilities":[]}"#)
                .unwrap();
        let limited: ModelMapping = serde_json::from_str(
            r#"{"alias":"limited","upstream":"upstream-limited","max_output_tokens":8192}"#,
        )
        .unwrap();

        assert_eq!(legacy.capabilities, None);
        assert_eq!(legacy.max_output_tokens, None);
        assert_eq!(declared.capabilities, Some(Vec::new()));
        assert_eq!(limited.max_output_tokens, Some(8192));
        assert_eq!(
            serde_json::from_str::<ModelMapping>(&serde_json::to_string(&limited).unwrap())
                .unwrap()
                .max_output_tokens,
            Some(8192)
        );
        assert_eq!(
            serde_json::from_str::<ModelCapability>("\"structured_output\"").unwrap(),
            ModelCapability::StructuredOutput
        );
    }

    #[test]
    fn legacy_settings_request_leaves_new_option_unspecified() {
        let input: SettingsInput =
            serde_json::from_str(r#"{"compact_tool_output":true,"max_attempts":4}"#).unwrap();
        assert_eq!(input.command_aware_tool_output, None);
        assert_eq!(input.request_timeout_seconds, None);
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
