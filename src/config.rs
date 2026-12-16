use crate::quota::QuotaStatusView;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ApiFormat {
    #[default]
    OpenAi,
    Anthropic,
    Ollama,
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
    SessionSticky,
    Strict,
    Fusion,
}

pub const MAX_COMBO_STICKY_LIMIT: u32 = 1_000;

fn default_combo_sticky_limit() -> u32 {
    1
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ModelCapability {
    Tools,
    Streaming,
    StructuredOutput,
    Embeddings,
    Images,
    ReasoningContinuity,
    TextToSpeech,
    SpeechToText,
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
    #[serde(default = "default_combo_target_enabled")]
    pub enabled: bool,
}

fn default_combo_target_enabled() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ModelCombo {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub strategy: ComboStrategy,
    #[serde(default = "default_combo_sticky_limit")]
    pub sticky_limit: u32,
    pub targets: Vec<ComboTarget>,
}

pub fn combo_has_routable_targets(
    combo: &ModelCombo,
    mut target_is_routable: impl FnMut(&ComboTarget) -> bool,
) -> bool {
    match combo.strategy {
        ComboStrategy::Strict => combo
            .targets
            .first()
            .is_some_and(|target| target.enabled && target_is_routable(target)),
        ComboStrategy::Fusion => {
            let mut enabled_targets = combo
                .targets
                .iter()
                .filter(|target| target.enabled)
                .collect::<Vec<_>>();
            let Some(judge) = enabled_targets.pop() else {
                return false;
            };
            target_is_routable(judge)
                && enabled_targets
                    .into_iter()
                    .filter(|target| target_is_routable(target))
                    .count()
                    >= 2
        }
        _ => combo
            .targets
            .iter()
            .any(|target| target.enabled && target_is_routable(target)),
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct ComboInput {
    pub name: String,
    #[serde(default)]
    pub strategy: ComboStrategy,
    #[serde(default)]
    pub sticky_limit: Option<u32>,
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

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum OAuthGrantType {
    AuthorizationCode,
    DeviceCode,
    RefreshToken,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct OAuthPolicy {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_scopes: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_grants: Option<Vec<OAuthGrantType>>,
}

impl OAuthPolicy {
    pub fn validate(&self) -> Result<(), String> {
        if let Some(scopes) = &self.allowed_scopes {
            if scopes.len() > 128 {
                return Err("OAuth scope allowlist cannot contain more than 128 entries".to_owned());
            }
            let mut seen = std::collections::HashSet::new();
            let mut total_bytes = 0usize;
            for scope in scopes {
                if scope.len() > 256 || !valid_oauth_scope_token(scope) {
                    return Err("OAuth scope allowlist contains a malformed scope".to_owned());
                }
                total_bytes = total_bytes.saturating_add(scope.len());
                if total_bytes > 4096 {
                    return Err("OAuth scope allowlist is too large".to_owned());
                }
                if !seen.insert(scope) {
                    return Err("OAuth scope allowlist entries must be unique".to_owned());
                }
            }
        }
        if let Some(grants) = &self.allowed_grants {
            let mut seen = std::collections::HashSet::new();
            if grants.iter().any(|grant| !seen.insert(*grant)) {
                return Err("OAuth grant allowlist entries must be unique".to_owned());
            }
        }
        Ok(())
    }

    pub fn validate_grant(&self, grant: OAuthGrantType) -> Result<(), String> {
        self.validate()?;
        if self
            .allowed_grants
            .as_ref()
            .is_some_and(|allowed| !allowed.contains(&grant))
        {
            return Err("OAuth grant type is not allowed by policy".to_owned());
        }
        Ok(())
    }

    pub fn validate_requested_scope(&self, requested_scope: Option<&str>) -> Result<(), String> {
        let Some(allowed) = &self.allowed_scopes else {
            return Ok(());
        };
        self.validate()?;
        let requested = parse_oauth_scopes(requested_scope)?;
        if requested
            .iter()
            .any(|scope| !allowed.iter().any(|item| item == scope))
        {
            return Err("Requested OAuth scope is outside the configured allowlist".to_owned());
        }
        Ok(())
    }

    pub fn validate_response_scope(
        &self,
        requested_scope: Option<&str>,
        response_scope: Option<&str>,
    ) -> Result<(), String> {
        let Some(allowed) = &self.allowed_scopes else {
            return Ok(());
        };
        self.validate()?;
        let effective_scope = match response_scope {
            Some(scope) => Some(scope),
            None => requested_scope,
        };
        let granted = parse_oauth_scopes(effective_scope)?;
        if granted
            .iter()
            .any(|scope| !allowed.iter().any(|item| item == scope))
        {
            return Err(
                "OAuth token response scope is outside the configured allowlist".to_owned(),
            );
        }
        Ok(())
    }
}

fn valid_oauth_scope_token(scope: &str) -> bool {
    !scope.is_empty()
        && scope.bytes().all(|byte| {
            byte == b'!' || (b'#'..=b'[').contains(&byte) || (b']'..=b'~').contains(&byte)
        })
}

fn parse_oauth_scopes(scope: Option<&str>) -> Result<std::collections::HashSet<String>, String> {
    let Some(scope) = scope else {
        return Ok(std::collections::HashSet::new());
    };
    if scope.is_empty() {
        return Ok(std::collections::HashSet::new());
    }
    if scope.len() > 4096 {
        return Err("OAuth scope value is too long".to_owned());
    }
    let mut scopes = std::collections::HashSet::new();
    for token in scope.split(' ') {
        if token.len() > 256 || !valid_oauth_scope_token(token) {
            return Err("OAuth scope value is malformed".to_owned());
        }
        if !scopes.insert(token.to_owned()) {
            return Err("OAuth scope value contains duplicate entries".to_owned());
        }
    }
    Ok(scopes)
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct OAuthConfig {
    pub authorization_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_authorization_url: Option<String>,
    pub access_token: Option<String>,
    pub refresh_token: Option<String>,
    pub token_url: Option<String>,
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub redirect_uri: Option<String>,
    pub scope: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub policy: Option<OAuthPolicy>,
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
                .device_authorization_url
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
            || self.policy.is_some()
    }

    pub fn is_setup_configured(&self) -> bool {
        let common = self
            .token_url
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty())
            && self
                .client_id
                .as_deref()
                .is_some_and(|value| !value.trim().is_empty());
        common
            && ((self
                .authorization_url
                .as_deref()
                .is_some_and(|value| !value.trim().is_empty())
                && self
                    .redirect_uri
                    .as_deref()
                    .is_some_and(|value| !value.trim().is_empty()))
                || self
                    .device_authorization_url
                    .as_deref()
                    .is_some_and(|value| !value.trim().is_empty()))
    }

    pub fn same_setup(&self, other: &Self) -> bool {
        self.authorization_url == other.authorization_url
            && self.device_authorization_url == other.device_authorization_url
            && self.token_url == other.token_url
            && self.client_id == other.client_id
            && self.client_secret == other.client_secret
            && self.redirect_uri == other.redirect_uri
            && self.scope == other.scope
            && self.policy == other.policy
            && self.token_request_encoding == other.token_request_encoding
    }

    pub fn validate_policy(&self) -> Result<(), String> {
        if let Some(policy) = &self.policy {
            policy.validate()?;
            policy.validate_requested_scope(self.scope.as_deref())?;
        }
        Ok(())
    }

    pub fn validate_grant(&self, grant: OAuthGrantType) -> Result<(), String> {
        self.validate_policy()?;
        if let Some(policy) = &self.policy {
            policy.validate_grant(grant)?;
        }
        Ok(())
    }
}

pub const MAX_RUNTIME_ENDPOINT_CANDIDATES: usize = 4;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct RuntimeEndpointCandidate {
    pub auth_mode: AuthMode,
    pub base_url: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct RuntimeTransportOverlay {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url_suffix: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub url_parameters: BTreeMap<String, String>,
    pub headers: BTreeMap<String, String>,
    pub endpoint_candidates: Vec<RuntimeEndpointCandidate>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_transport: Option<RuntimeTransportOverlay>,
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
            runtime_transport: None,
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
            runtime_transport: None,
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
                    || oauth
                        .device_authorization_url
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
    pub runtime_transport_configured: bool,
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
            runtime_transport_configured: account.runtime_transport.is_some(),
            has_api_key: account.api_key.as_deref().is_some_and(|v| !v.is_empty()),
            oauth_enabled: account.oauth.as_ref().is_some_and(|oauth| {
                oauth.access_token.as_deref().is_some_and(|v| !v.is_empty())
                    || oauth
                        .refresh_token
                        .as_deref()
                        .is_some_and(|v| !v.is_empty())
            }),
            oauth_configured: account
                .oauth
                .as_ref()
                .is_some_and(OAuthConfig::is_setup_configured),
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
                account
                    .oauth
                    .as_ref()
                    .is_some_and(OAuthConfig::is_setup_configured)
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
    #[serde(default)]
    pub runtime_transport: Option<RuntimeTransportOverlay>,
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
    AudioSpeech,
    AudioTranscription,
    WebSearch,
    WebFetch,
}

impl ClientApiEndpoint {
    pub const ALL: [Self; 10] = [
        Self::ModelsRead,
        Self::ChatCompletions,
        Self::LegacyCompletions,
        Self::Responses,
        Self::AnthropicMessages,
        Self::Embeddings,
        Self::AudioSpeech,
        Self::AudioTranscription,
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
    fn oauth_policy_validates_scopes_grants_and_legacy_defaults() {
        let oauth: OAuthConfig =
            serde_json::from_str(r#"{"scope":"read models:write","access_token":"token"}"#)
                .unwrap();
        assert!(oauth.policy.is_none());
        assert!(oauth.validate_policy().is_ok());

        let policy = OAuthPolicy {
            allowed_scopes: Some(vec!["read".to_owned(), "models:write".to_owned()]),
            allowed_grants: Some(vec![
                OAuthGrantType::AuthorizationCode,
                OAuthGrantType::RefreshToken,
            ]),
        };
        let oauth = OAuthConfig {
            scope: Some("read models:write".to_owned()),
            policy: Some(policy.clone()),
            ..OAuthConfig::default()
        };
        assert!(
            oauth
                .validate_grant(OAuthGrantType::AuthorizationCode)
                .is_ok()
        );
        assert!(oauth.validate_grant(OAuthGrantType::RefreshToken).is_ok());
        assert!(
            policy
                .validate_response_scope(Some("read models:write"), Some("read"))
                .is_ok()
        );
        assert!(
            policy
                .validate_response_scope(Some("read"), Some("admin"))
                .is_err()
        );

        let denied = OAuthPolicy {
            allowed_scopes: Some(vec!["read".to_owned()]),
            allowed_grants: Some(vec![OAuthGrantType::RefreshToken]),
        };
        assert!(
            denied
                .validate_grant(OAuthGrantType::AuthorizationCode)
                .is_err()
        );
        assert!(denied.validate_requested_scope(Some("read admin")).is_err());
    }

    #[test]
    fn oauth_policy_rejects_malformed_and_duplicate_descriptors() {
        for descriptor in [
            r#"{"allowed_scopes":["read write"]}"#,
            r#"{"allowed_scopes":["read","read"]}"#,
            r#"{"allowed_grants":["refresh_token","refresh_token"]}"#,
        ] {
            let policy: OAuthPolicy = serde_json::from_str(descriptor).unwrap();
            assert!(
                policy.validate().is_err(),
                "descriptor was accepted: {descriptor}"
            );
        }
        assert!(serde_json::from_str::<OAuthPolicy>(r#"{"unexpected":true}"#).is_err());
        assert!(serde_json::from_str::<OAuthPolicy>(r#"{"allowed_grants":["implicit"]}"#).is_err());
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
        assert_eq!(combo.sticky_limit, 1);
        assert_eq!(input.sticky_limit, None);
        assert!(combo.targets[0].enabled);
        assert!(input.targets[0].enabled);
    }

    #[test]
    fn session_sticky_combo_strategy_has_a_stable_api_value() {
        let input: ComboInput = serde_json::from_str(
            r#"{"name":"sticky","strategy":"session_sticky","sticky_limit":3,"targets":[{"provider_id":"p","model_alias":"m"}]}"#,
        )
        .unwrap();
        assert_eq!(input.strategy, ComboStrategy::SessionSticky);
        assert_eq!(input.sticky_limit, Some(3));
        assert_eq!(
            serde_json::to_value(input.strategy).unwrap(),
            serde_json::json!("session_sticky")
        );
    }

    #[test]
    fn combo_target_enabled_round_trips_explicit_disabled_state() {
        let target: ComboTarget =
            serde_json::from_str(r#"{"provider_id":"p","model_alias":"m","enabled":false}"#)
                .unwrap();
        assert!(!target.enabled);
        assert_eq!(serde_json::to_value(target).unwrap()["enabled"], false);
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
        assert_eq!(
            serde_json::from_str::<ModelCapability>("\"reasoning_continuity\"").unwrap(),
            ModelCapability::ReasoningContinuity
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
