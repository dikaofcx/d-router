use crate::config::{
    AccountSelection, AppConfig, ClientApiAccountRef, ClientApiEndpoint, ClientApiKey,
    ComboStrategy, CredentialAccount, MAX_COMBO_STICKY_LIMIT, ModelCapability, ModelCombo,
    ModelMapping, OAuthConfig, Provider, SettingsInput, combo_has_routable_targets,
};
use crate::device_oauth::PendingDeviceOAuth;
use crate::oauth::PendingOAuth;
use crate::quota::{QuotaStatus, QuotaStatusView, StoredQuotaStatus};
use crate::streaming::TokenUsage;
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OpenFlags, params};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet, VecDeque},
    env,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Weak},
    time::{Duration, Instant},
};
use tokio::sync::{Mutex, RwLock};

type OAuthRefreshLockMap = HashMap<(String, String), Weak<Mutex<()>>>;
type ComboStickyRotationKey = (String, u8);
const MODEL_DISCOVERY_CACHE_TTL: Duration = Duration::from_secs(60);
const MODEL_DISCOVERY_CACHE_STALE_GRACE: Duration = Duration::from_secs(300);
const MODEL_DISCOVERY_CACHE_LIMIT: usize = 256;
const ACCOUNT_MODEL_COOLDOWN_LIMIT: usize = 4096;
const ACCOUNT_MODEL_COOLDOWN_MAX: Duration = Duration::from_secs(900);
const ACCOUNT_MODEL_BACKOFF_BASE: Duration = Duration::from_secs(2);
const ACCOUNT_MODEL_BACKOFF_MAX: Duration = Duration::from_secs(300);
const ACCOUNT_MODEL_PROVIDER_RESET_MAX: Duration = Duration::from_secs(1800);
const ACCOUNT_MODEL_BACKOFF_MAX_LEVEL: u32 = 15;
const ACCOUNT_MODEL_BACKOFF_RETENTION: Duration = Duration::from_secs(1800);
const QUOTA_PROVIDER_SCOPE: &str = "provider";
const QUOTA_ACCOUNT_SCOPE: &str = "account";
const LOCAL_ADMISSION_STATE_TTL: Duration = Duration::from_secs(600);
const LOCAL_ADMISSION_MAX_RPM: u32 = 1_000_000;
const LOCAL_ADMISSION_MAX_BURST: u32 = 1_000;
const SESSION_STICKY_TTL: Duration = Duration::from_secs(2 * 60 * 60);
const SESSION_STICKY_LIMIT: usize = 5_000;
const SESSION_STICKY_ID_MAX_BYTES: usize = 256;

type SessionStickyKey = (String, [u8; 32]);

struct ModelDiscoveryCacheEntry {
    models: Vec<String>,
    expires_at: Instant,
    stale_until: Instant,
}

struct SessionStickyTarget {
    provider_id: String,
    model_alias: String,
    last_seen: Instant,
}

#[derive(Default)]
struct ComboRotationCursor {
    index: usize,
    consecutive_uses: u32,
}

fn next_combo_rotation_index(
    cursors: &mut HashMap<ComboStickyRotationKey, ComboRotationCursor>,
    key: ComboStickyRotationKey,
    group_len: usize,
    sticky_limit: u32,
) -> usize {
    let cursor = cursors.entry(key).or_default();
    let current_index = cursor.index % group_len;
    cursor.consecutive_uses = cursor.consecutive_uses.saturating_add(1);
    if cursor.consecutive_uses >= sticky_limit.clamp(1, MAX_COMBO_STICKY_LIMIT) {
        cursor.index = (current_index + 1) % group_len;
        cursor.consecutive_uses = 0;
    } else {
        cursor.index = current_index;
    }
    current_index
}

fn new_session_sticky_hash_key() -> [u8; 32] {
    let first = uuid::Uuid::new_v4();
    let second = uuid::Uuid::new_v4();
    let mut hasher = Sha256::new();
    hasher.update(first.as_bytes());
    hasher.update(second.as_bytes());
    hasher.finalize().into()
}

fn prune_session_sticky_targets(
    targets: &mut HashMap<SessionStickyKey, SessionStickyTarget>,
    now: Instant,
) {
    targets
        .retain(|_, target| now.saturating_duration_since(target.last_seen) <= SESSION_STICKY_TTL);
}

fn insert_session_sticky_target(
    targets: &mut HashMap<SessionStickyKey, SessionStickyTarget>,
    key: SessionStickyKey,
    target: SessionStickyTarget,
    now: Instant,
) {
    prune_session_sticky_targets(targets, now);
    if !targets.contains_key(&key)
        && targets.len() >= SESSION_STICKY_LIMIT
        && let Some(oldest_key) = targets
            .iter()
            .min_by_key(|(_, target)| target.last_seen)
            .map(|(key, _)| key.clone())
    {
        targets.remove(&oldest_key);
    }
    targets.insert(key, target);
}

#[derive(Clone, Debug, Serialize)]
pub struct UsageEvent {
    pub request_id: String,
    pub attempt_index: u32,
    pub at: String,
    pub model: String,
    pub provider: String,
    pub provider_id: String,
    pub account_name: String,
    pub upstream_model: String,
    pub outcome: String,
    pub http_status: Option<u16>,
    pub failure_kind: Option<String>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub input_tokens_reported: bool,
    pub output_tokens_reported: bool,
    pub cached_input_tokens: Option<u64>,
    pub cache_creation_input_tokens: Option<u64>,
    pub reasoning_output_tokens: Option<u64>,
    pub duration_ms: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct ModelPrice {
    pub model: String,
    pub input_usd_per_million: f64,
    pub output_usd_per_million: f64,
}

#[derive(Default)]
struct UsageMetrics {
    requests: u64,
    succeeded: u64,
    failed: u64,
    input_tokens: u64,
    output_tokens: u64,
    recent: VecDeque<UsageEvent>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct ProviderRuntimeStatus {
    pub cooldown_remaining_seconds: Option<u64>,
    pub consecutive_failures: u32,
}

pub struct RouteCandidates {
    pub candidates: Vec<(Provider, ModelMapping)>,
    pub configured: bool,
    pub capability_excluded: usize,
    pub capacity_excluded: usize,
    pub is_combo: bool,
    pub retry_after_seconds: Option<u64>,
    pub quota_retry_after_seconds: Option<u64>,
    pub budget_limited: usize,
    pub budget_unknown: usize,
}

fn model_capability_rank(mapping: &ModelMapping, required: &[ModelCapability]) -> Option<u8> {
    if required.is_empty() {
        return Some(0);
    }
    match mapping.capabilities.as_deref() {
        None => Some(1),
        Some(capabilities)
            if required
                .iter()
                .all(|required| capabilities.contains(required)) =>
        {
            Some(0)
        }
        Some(_) => None,
    }
}

#[derive(Clone, Debug, Default)]
struct ProviderSpend {
    requests: u64,
    estimated_cost_usd: Option<f64>,
}

#[derive(Clone, Copy, Debug)]
struct ComboRouteMetric {
    attempts: u64,
    successes: u64,
    p95_success_ms: Option<u64>,
}

#[derive(Clone, Debug)]
struct ProviderCooldown {
    failures: u32,
    until: Instant,
}
#[derive(Clone, Debug)]
struct AccountModelCooldown {
    failures: u32,
    until: Instant,
    last_failure: Instant,
}
#[derive(Default)]
struct ApiRateLimiter {
    requests: HashMap<String, VecDeque<Instant>>,
}
impl ApiRateLimiter {
    fn admit(&mut self, key_id: &str, limit: u32, now: Instant) -> Option<u64> {
        const WINDOW: Duration = Duration::from_secs(60);
        for requests in self.requests.values_mut() {
            while requests
                .front()
                .is_some_and(|started| now.duration_since(*started) >= WINDOW)
            {
                requests.pop_front();
            }
        }
        self.requests.retain(|_, requests| !requests.is_empty());

        let requests = self.requests.entry(key_id.to_owned()).or_default();
        if limit == 0 {
            return Some(60);
        }
        if requests.len() >= limit as usize {
            let remaining = WINDOW.saturating_sub(now.duration_since(*requests.front()?));
            let seconds = remaining
                .as_secs()
                .saturating_add(u64::from(remaining.subsec_nanos() > 0))
                .max(1);
            return Some(seconds);
        }
        requests.push_back(now);
        None
    }
}

#[derive(Clone, Debug)]
struct GcraState {
    theoretical_arrival: Instant,
    last_touched: Instant,
}

#[derive(Default)]
struct LocalAdmissionLimiter {
    buckets: HashMap<(String, String, String), GcraState>,
}

impl LocalAdmissionLimiter {
    fn admit(
        &mut self,
        key: (String, String, String),
        requests_per_minute: u32,
        burst: u32,
        now: Instant,
    ) -> Option<u64> {
        if requests_per_minute == 0 {
            return Some(60);
        }
        self.buckets.retain(|_, state| {
            state.theoretical_arrival > now
                || now.saturating_duration_since(state.last_touched) < LOCAL_ADMISSION_STATE_TTL
        });
        let limit = requests_per_minute.min(LOCAL_ADMISSION_MAX_RPM);
        let burst = burst.clamp(1, LOCAL_ADMISSION_MAX_BURST);
        let interval = Duration::from_nanos(60_000_000_000 / u64::from(limit));
        let burst_tolerance = interval.saturating_mul(burst.saturating_sub(1));
        let state = self.buckets.entry(key).or_insert(GcraState {
            theoretical_arrival: now,
            last_touched: now,
        });
        let allow_at = state
            .theoretical_arrival
            .checked_sub(burst_tolerance)
            .unwrap_or(now);
        state.last_touched = now;
        if now < allow_at {
            return Some(ceil_seconds(allow_at.saturating_duration_since(now)).max(1));
        }
        state.theoretical_arrival = state.theoretical_arrival.max(now) + interval;
        None
    }

    fn preview_delay(
        &self,
        key: &(String, String, String),
        requests_per_minute: u32,
        burst: u32,
        now: Instant,
    ) -> Option<u64> {
        if requests_per_minute == 0 {
            return Some(60);
        }
        let limit = requests_per_minute.min(LOCAL_ADMISSION_MAX_RPM);
        let burst = burst.clamp(1, LOCAL_ADMISSION_MAX_BURST);
        let interval = Duration::from_nanos(60_000_000_000 / u64::from(limit));
        let burst_tolerance = interval.saturating_mul(burst.saturating_sub(1));
        let allow_at = self
            .buckets
            .get(key)
            .and_then(|state| state.theoretical_arrival.checked_sub(burst_tolerance))
            .unwrap_or(now);
        (now < allow_at).then(|| ceil_seconds(allow_at.saturating_duration_since(now)).max(1))
    }

    fn remove_account(&mut self, provider_id: &str, account_id: &str) {
        self.buckets
            .retain(|(provider, account, _), _| provider != provider_id || account != account_id);
    }

    fn remove_provider(&mut self, provider_id: &str) {
        self.buckets
            .retain(|(provider, _, _), _| provider != provider_id);
    }
}
#[derive(Clone)]
pub struct AppState(pub Arc<InnerState>);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApiRequestAccess {
    Unauthorized,
    Unrestricted,
    Managed {
        key_id: String,
        allowed_models: Vec<String>,
        requests_per_minute: Option<u32>,
        allowed_accounts: Option<Vec<ClientApiAccountRef>>,
        allowed_endpoints: Option<Vec<ClientApiEndpoint>>,
    },
}

impl ApiRequestAccess {
    pub fn allows_model(&self, model: &str) -> bool {
        match self {
            Self::Unrestricted => true,
            Self::Managed { allowed_models, .. } => {
                allowed_models.is_empty() || allowed_models.iter().any(|allowed| allowed == model)
            }
            Self::Unauthorized => false,
        }
    }

    pub fn allows_endpoint(&self, endpoint: ClientApiEndpoint) -> bool {
        match self {
            Self::Unrestricted => true,
            Self::Managed {
                allowed_endpoints: None,
                ..
            } => true,
            Self::Managed {
                allowed_endpoints: Some(allowed),
                ..
            } => allowed.contains(&endpoint),
            Self::Unauthorized => false,
        }
    }

    pub fn allows_account(&self, provider_id: &str, account_id: &str) -> bool {
        match self {
            Self::Unrestricted => true,
            Self::Managed {
                allowed_accounts: None,
                ..
            } => true,
            Self::Managed {
                allowed_accounts: Some(allowed),
                ..
            } => allowed
                .iter()
                .any(|entry| entry.provider_id == provider_id && entry.account_id == account_id),
            Self::Unauthorized => false,
        }
    }

    pub fn has_account_restriction(&self) -> bool {
        matches!(
            self,
            Self::Managed {
                allowed_accounts: Some(_),
                ..
            }
        )
    }

    fn session_namespace(&self) -> Option<&str> {
        match self {
            Self::Unrestricted => Some("unrestricted"),
            Self::Managed { key_id, .. } => Some(key_id),
            Self::Unauthorized => None,
        }
    }

    fn account_scope_key(&self) -> Option<&str> {
        match self {
            Self::Managed {
                key_id,
                allowed_accounts: Some(_),
                ..
            } => Some(key_id),
            _ => None,
        }
    }
}

pub struct InnerState {
    config: RwLock<AppConfig>,
    pub config_path: PathBuf,
    usage_db: Mutex<Connection>,
    rotation: Mutex<HashMap<String, usize>>,
    combo_rotation: Mutex<HashMap<ComboStickyRotationKey, ComboRotationCursor>>,
    cooldowns: Mutex<HashMap<String, ProviderCooldown>>,
    account_cooldowns: Mutex<HashMap<(String, String), ProviderCooldown>>,
    account_model_cooldowns: Mutex<HashMap<(String, String, String), AccountModelCooldown>>,
    quota_status: Mutex<HashMap<String, QuotaStatus>>,
    account_quota_status: Mutex<HashMap<(String, String), QuotaStatus>>,
    api_rate_limiter: Mutex<ApiRateLimiter>,
    local_admission_limiter: Mutex<LocalAdmissionLimiter>,
    model_discovery_cache: Mutex<HashMap<String, ModelDiscoveryCacheEntry>>,
    session_sticky_targets: Mutex<HashMap<SessionStickyKey, SessionStickyTarget>>,
    session_sticky_hash_key: [u8; 32],
    oauth_refresh_locks: Mutex<OAuthRefreshLockMap>,
    pub oauth_pending: Mutex<HashMap<String, PendingOAuth>>,
    pub oauth_device_pending: Mutex<HashMap<String, PendingDeviceOAuth>>,
    metrics: Mutex<UsageMetrics>,
    pub api_key: Option<String>,
    pub admin_token: Option<String>,
    started: Instant,
}

pub fn configured_config_path() -> PathBuf {
    env::var_os("D_ROUTER_CONFIG")
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("HOME").map(|home| PathBuf::from(home).join(".config/d-router/config.json"))
        })
        .unwrap_or_else(|| PathBuf::from("./d-router-config.json"))
}

fn configured_usage_db_path_for(config_path: &Path) -> PathBuf {
    env::var_os("D_ROUTER_USAGE_DB")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            config_path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .map(|parent| parent.join("usage.sqlite"))
                .unwrap_or_else(|| PathBuf::from("./d-router-usage.sqlite"))
        })
}

pub fn configured_usage_db_path() -> PathBuf {
    configured_usage_db_path_for(&configured_config_path())
}

pub fn configured_bind() -> (String, u16) {
    let host = env::var("D_ROUTER_HOST").unwrap_or_else(|_| "127.0.0.1".to_owned());
    let port = env::var("D_ROUTER_PORT")
        .ok()
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(20128);
    (host, port)
}

/// Read configuration without creating or modifying the file.
pub fn load_config_read_only() -> anyhow::Result<AppConfig> {
    match fs::read(configured_config_path()) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(AppConfig::default()),
        Err(error) => Err(error.into()),
    }
}

/// Probe an existing SQLite file with a read-only connection; never creates a database.
pub fn read_only_database_readiness(path: &Path) -> Result<(), &'static str> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| "storage_unavailable")?;
    db.busy_timeout(Duration::from_millis(25))
        .map_err(|_| "storage_unavailable")?;
    db.query_row("SELECT 1 FROM sqlite_master LIMIT 1", [], |row| {
        row.get::<_, i64>(0)
    })
    .map(|_| ())
    .map_err(|_| "storage_unavailable")
}

impl AppState {
    pub fn load() -> anyhow::Result<Self> {
        let config_path = configured_config_path();
        let config = if config_path.exists() {
            let bytes = fs::read(&config_path)?;
            serde_json::from_slice::<AppConfig>(&bytes)?
        } else {
            AppConfig::default()
        };
        let usage_db_path = configured_usage_db_path_for(&config_path);
        let usage_db = open_usage_db(&usage_db_path)?;
        let (quota_status, account_quota_status) = load_quota_snapshots(&usage_db)?;
        Ok(Self(Arc::new(InnerState {
            config: RwLock::new(config),
            config_path,
            usage_db: Mutex::new(usage_db),
            rotation: Mutex::new(HashMap::new()),
            combo_rotation: Mutex::new(HashMap::new()),
            cooldowns: Mutex::new(HashMap::new()),
            account_cooldowns: Mutex::new(HashMap::new()),
            account_model_cooldowns: Mutex::new(HashMap::new()),
            quota_status: Mutex::new(quota_status),
            account_quota_status: Mutex::new(account_quota_status),
            api_rate_limiter: Mutex::new(ApiRateLimiter::default()),
            local_admission_limiter: Mutex::new(LocalAdmissionLimiter::default()),
            model_discovery_cache: Mutex::new(HashMap::new()),
            session_sticky_targets: Mutex::new(HashMap::new()),
            session_sticky_hash_key: new_session_sticky_hash_key(),
            oauth_refresh_locks: Mutex::new(HashMap::new()),
            oauth_pending: Mutex::new(HashMap::new()),
            oauth_device_pending: Mutex::new(HashMap::new()),
            metrics: Mutex::new(UsageMetrics::default()),
            api_key: env::var("D_ROUTER_API_KEY").ok().filter(|s| !s.is_empty()),
            admin_token: env::var("D_ROUTER_ADMIN_TOKEN")
                .ok()
                .filter(|s| !s.is_empty()),
            started: Instant::now(),
        })))
    }

    #[cfg(test)]
    pub(crate) fn test_with_config(config: AppConfig, config_path: PathBuf) -> Self {
        Self(Arc::new(InnerState {
            config: RwLock::new(config),
            config_path,
            usage_db: Mutex::new(open_usage_db(PathBuf::from(":memory:").as_path()).unwrap()),
            rotation: Mutex::new(HashMap::new()),
            combo_rotation: Mutex::new(HashMap::new()),
            cooldowns: Mutex::new(HashMap::new()),
            account_cooldowns: Mutex::new(HashMap::new()),
            account_model_cooldowns: Mutex::new(HashMap::new()),
            quota_status: Mutex::new(HashMap::new()),
            account_quota_status: Mutex::new(HashMap::new()),
            api_rate_limiter: Mutex::new(ApiRateLimiter::default()),
            local_admission_limiter: Mutex::new(LocalAdmissionLimiter::default()),
            model_discovery_cache: Mutex::new(HashMap::new()),
            session_sticky_targets: Mutex::new(HashMap::new()),
            session_sticky_hash_key: new_session_sticky_hash_key(),
            oauth_refresh_locks: Mutex::new(HashMap::new()),
            oauth_pending: Mutex::new(HashMap::new()),
            oauth_device_pending: Mutex::new(HashMap::new()),
            metrics: Mutex::new(UsageMetrics::default()),
            api_key: None,
            admin_token: None,
            started: Instant::now(),
        }))
    }

    pub async fn config_snapshot(&self) -> AppConfig {
        self.0.config.read().await.clone()
    }

    fn session_sticky_key(
        &self,
        combo_id: Option<&str>,
        session_id: Option<&str>,
        access: &ApiRequestAccess,
    ) -> Option<SessionStickyKey> {
        let combo_id = combo_id?;
        let session_id = session_id?;
        if session_id.trim().is_empty() || session_id.len() > SESSION_STICKY_ID_MAX_BYTES {
            return None;
        }
        let namespace = access.session_namespace()?;
        let mut hasher = Sha256::new();
        hasher.update(b"d-router/session-sticky/v1\0");
        hasher.update(self.0.session_sticky_hash_key);
        hasher.update((namespace.len() as u64).to_be_bytes());
        hasher.update(namespace.as_bytes());
        hasher.update((session_id.len() as u64).to_be_bytes());
        hasher.update(session_id.as_bytes());
        Some((combo_id.to_owned(), hasher.finalize().into()))
    }

    pub async fn prioritize_session_sticky_candidate(
        &self,
        combo_id: Option<&str>,
        session_id: Option<&str>,
        access: &ApiRequestAccess,
        candidates: &mut [(Provider, ModelMapping)],
    ) {
        let Some(key) = self.session_sticky_key(combo_id, session_id, access) else {
            return;
        };
        let now = Instant::now();
        let mut targets = self.0.session_sticky_targets.lock().await;
        prune_session_sticky_targets(&mut targets, now);
        let Some(target) = targets
            .get(&key)
            .map(|target| (target.provider_id.clone(), target.model_alias.clone()))
        else {
            return;
        };
        if let Some(index) = candidates
            .iter()
            .position(|(provider, mapping)| provider.id == target.0 && mapping.alias == target.1)
        {
            candidates.swap(0, index);
            if let Some(entry) = targets.get_mut(&key) {
                entry.last_seen = now;
            }
        } else {
            targets.remove(&key);
        }
    }

    pub async fn remember_session_sticky_target(
        &self,
        combo_id: Option<&str>,
        session_id: Option<&str>,
        access: &ApiRequestAccess,
        provider_id: &str,
        model_alias: &str,
    ) {
        let Some(key) = self.session_sticky_key(combo_id, session_id, access) else {
            return;
        };
        let now = Instant::now();
        let mut targets = self.0.session_sticky_targets.lock().await;
        insert_session_sticky_target(
            &mut targets,
            key,
            SessionStickyTarget {
                provider_id: provider_id.to_owned(),
                model_alias: model_alias.to_owned(),
                last_seen: now,
            },
            now,
        );
    }

    pub async fn clear_session_sticky_target(
        &self,
        combo_id: Option<&str>,
        session_id: Option<&str>,
        access: &ApiRequestAccess,
    ) {
        let Some(key) = self.session_sticky_key(combo_id, session_id, access) else {
            return;
        };
        self.0.session_sticky_targets.lock().await.remove(&key);
    }

    pub fn database_readiness(&self) -> Result<(), &'static str> {
        let db = self.0.usage_db.try_lock().map_err(|_| "storage_busy")?;
        db.query_row("SELECT 1 FROM sqlite_master LIMIT 1", [], |row| {
            row.get::<_, i64>(0)
        })
        .map(|_| ())
        .map_err(|_| "storage_unavailable")
    }

    pub async fn cached_discovered_models(&self, key: &str) -> Option<(Vec<String>, u64)> {
        let now = Instant::now();
        let mut cache = self.0.model_discovery_cache.lock().await;
        cache.retain(|_, entry| entry.stale_until > now);
        let entry = cache.get(key)?;
        if entry.expires_at <= now {
            return None;
        }
        Some((
            entry.models.clone(),
            ceil_seconds(entry.expires_at.saturating_duration_since(now)),
        ))
    }

    pub async fn stale_discovered_models(&self, key: &str) -> Option<(Vec<String>, u64)> {
        let now = Instant::now();
        let mut cache = self.0.model_discovery_cache.lock().await;
        cache.retain(|_, entry| entry.stale_until > now);
        let entry = cache.get(key)?;
        if entry.expires_at > now {
            return None;
        }
        Some((
            entry.models.clone(),
            ceil_seconds(entry.stale_until.saturating_duration_since(now)),
        ))
    }

    #[cfg(test)]
    pub async fn expire_discovered_models_for_test(&self, key: &str) {
        if let Some(entry) = self.0.model_discovery_cache.lock().await.get_mut(key) {
            let now = Instant::now();
            entry.expires_at = now - Duration::from_secs(1);
            entry.stale_until = now + MODEL_DISCOVERY_CACHE_STALE_GRACE;
        }
    }

    #[cfg(test)]
    pub async fn expire_stale_discovered_models_for_test(&self, key: &str) {
        if let Some(entry) = self.0.model_discovery_cache.lock().await.get_mut(key) {
            let expired_at = Instant::now() - Duration::from_secs(1);
            entry.expires_at = expired_at;
            entry.stale_until = expired_at;
        }
    }

    pub async fn cache_discovered_models(&self, key: String, models: Vec<String>) -> u64 {
        let now = Instant::now();
        let mut cache = self.0.model_discovery_cache.lock().await;
        cache.retain(|_, entry| entry.stale_until > now);
        if !cache.contains_key(&key)
            && cache.len() >= MODEL_DISCOVERY_CACHE_LIMIT
            && let Some(oldest) = cache
                .iter()
                .min_by_key(|(_, entry)| entry.stale_until)
                .map(|(key, _)| key.clone())
        {
            cache.remove(&oldest);
        }
        let expires_at = now + MODEL_DISCOVERY_CACHE_TTL;
        cache.insert(
            key,
            ModelDiscoveryCacheEntry {
                models,
                expires_at,
                stale_until: expires_at + MODEL_DISCOVERY_CACHE_STALE_GRACE,
            },
        );
        MODEL_DISCOVERY_CACHE_TTL.as_secs()
    }

    pub async fn oauth_refresh_lock(&self, provider_id: &str, account_id: &str) -> Arc<Mutex<()>> {
        let mut locks = self.0.oauth_refresh_locks.lock().await;
        locks.retain(|_, lock| lock.strong_count() > 0);
        let key = (provider_id.to_owned(), account_id.to_owned());
        if let Some(lock) = locks.get(&key).and_then(Weak::upgrade) {
            return lock;
        }
        let lock = Arc::new(Mutex::new(()));
        locks.insert(key, Arc::downgrade(&lock));
        lock
    }

    pub async fn add_client_api_key(&self, key: ClientApiKey) -> anyhow::Result<()> {
        let mut config = self.config_snapshot().await;
        if config.client_api_keys.len() >= 100 {
            anyhow::bail!("A maximum of 100 client API keys can be saved");
        }
        if config
            .client_api_keys
            .iter()
            .any(|existing| existing.id == key.id || existing.name.eq_ignore_ascii_case(&key.name))
        {
            anyhow::bail!("A client API key with this ID or name already exists");
        }
        config.client_api_keys.push(key);
        config.require_api_key = true;
        self.save_config(config).await
    }

    pub async fn set_client_api_key_enabled(
        &self,
        id: &str,
        enabled: bool,
    ) -> anyhow::Result<bool> {
        let mut config = self.config_snapshot().await;
        let Some(key) = config.client_api_keys.iter_mut().find(|key| key.id == id) else {
            return Ok(false);
        };
        key.enabled = enabled;
        self.save_config(config).await?;
        self.clear_api_rate_limit(id).await;
        Ok(true)
    }

    pub async fn rotate_client_api_key(
        &self,
        id: &str,
        prefix: String,
        key_hash: String,
    ) -> anyhow::Result<bool> {
        let mut config = self.config_snapshot().await;
        let Some(key) = config.client_api_keys.iter_mut().find(|key| key.id == id) else {
            return Ok(false);
        };
        key.prefix = prefix;
        key.key_hash = key_hash;
        self.save_config(config).await?;
        self.clear_api_rate_limit(id).await;
        Ok(true)
    }

    pub async fn set_client_api_key_models(
        &self,
        id: &str,
        allowed_models: Vec<String>,
    ) -> anyhow::Result<bool> {
        let mut config = self.config_snapshot().await;
        let Some(key) = config.client_api_keys.iter_mut().find(|key| key.id == id) else {
            return Ok(false);
        };
        key.allowed_models = allowed_models;
        self.save_config(config).await?;
        self.clear_api_rate_limit(id).await;
        Ok(true)
    }

    pub async fn set_client_api_key_access(
        &self,
        id: &str,
        allowed_models: Vec<String>,
        requests_per_minute: Option<u32>,
        allowed_accounts: Option<Vec<ClientApiAccountRef>>,
        allowed_endpoints: Option<Vec<ClientApiEndpoint>>,
        expires_at: Option<Option<String>>,
    ) -> anyhow::Result<bool> {
        let mut config = self.config_snapshot().await;
        let Some(key) = config.client_api_keys.iter_mut().find(|key| key.id == id) else {
            return Ok(false);
        };
        key.allowed_models = allowed_models;
        key.requests_per_minute = requests_per_minute;
        key.allowed_accounts = allowed_accounts;
        key.allowed_endpoints = allowed_endpoints;
        if let Some(expires_at) = expires_at {
            key.expires_at = expires_at;
        }
        self.save_config(config).await?;
        self.clear_api_rate_limit(id).await;
        Ok(true)
    }

    async fn clear_api_rate_limit(&self, id: &str) {
        self.0.api_rate_limiter.lock().await.requests.remove(id);
    }

    pub async fn delete_client_api_key(&self, id: &str) -> anyhow::Result<bool> {
        let mut config = self.config_snapshot().await;
        let old_len = config.client_api_keys.len();
        config.client_api_keys.retain(|key| key.id != id);
        if config.client_api_keys.len() == old_len {
            return Ok(false);
        }
        self.save_config(config).await?;
        self.clear_api_rate_limit(id).await;
        Ok(true)
    }

    pub async fn set_require_api_key(&self, required: bool) -> anyhow::Result<()> {
        let mut config = self.config_snapshot().await;
        config.require_api_key = required;
        self.save_config(config).await
    }

    fn client_api_key_expired_at(expires_at: Option<&str>, now: DateTime<Utc>) -> bool {
        let Some(expires_at) = expires_at else {
            return false;
        };
        DateTime::parse_from_rfc3339(expires_at)
            .map(|expiry| expiry.with_timezone(&Utc) <= now)
            .unwrap_or(true)
    }

    pub fn api_auth_configured_for(config: &AppConfig, environment_api_key: Option<&str>) -> bool {
        if environment_api_key.is_some_and(|key| !key.is_empty()) {
            return true;
        }
        config.require_api_key
            && config.client_api_keys.iter().any(|key| {
                key.enabled
                    && !Self::client_api_key_expired_at(key.expires_at.as_deref(), Utc::now())
            })
    }

    pub async fn api_request_access(&self, presented: Option<&str>) -> ApiRequestAccess {
        let config = self.0.config.read().await;
        if let Some(presented) = presented {
            if self
                .0
                .api_key
                .as_deref()
                .is_some_and(|expected| constant_time_equal(expected, presented))
            {
                return ApiRequestAccess::Unrestricted;
            }
            let presented_hash = hash_client_api_key(presented);
            if let Some(key) = config
                .client_api_keys
                .iter()
                .find(|key| key.enabled && constant_time_equal(&key.key_hash, &presented_hash))
            {
                if Self::client_api_key_expired_at(key.expires_at.as_deref(), Utc::now()) {
                    return ApiRequestAccess::Unauthorized;
                }
                return ApiRequestAccess::Managed {
                    key_id: key.id.clone(),
                    allowed_models: key.allowed_models.clone(),
                    requests_per_minute: key.requests_per_minute,
                    allowed_accounts: key.allowed_accounts.clone(),
                    allowed_endpoints: key.allowed_endpoints.clone(),
                };
            }
        }
        if self.0.api_key.is_none() && !config.require_api_key {
            ApiRequestAccess::Unrestricted
        } else {
            ApiRequestAccess::Unauthorized
        }
    }

    pub async fn api_auth_configured(&self) -> bool {
        let config = self.0.config.read().await;
        Self::api_auth_configured_for(&config, self.0.api_key.as_deref())
    }

    pub async fn rate_limit_delay(&self, access: &ApiRequestAccess) -> Option<u64> {
        let ApiRequestAccess::Managed {
            key_id,
            requests_per_minute: Some(limit),
            ..
        } = access
        else {
            return None;
        };
        self.0
            .api_rate_limiter
            .lock()
            .await
            .admit(key_id, *limit, Instant::now())
    }

    pub async fn local_admission_delay(
        &self,
        provider_id: &str,
        account: &CredentialAccount,
        model_alias: &str,
    ) -> Option<u64> {
        let requests_per_minute = account.admission_requests_per_minute?;
        self.0.local_admission_limiter.lock().await.admit(
            (
                provider_id.to_owned(),
                account.id.clone(),
                model_alias.to_owned(),
            ),
            requests_per_minute,
            account.admission_burst.unwrap_or(1),
            Instant::now(),
        )
    }

    pub async fn local_admission_delay_preview(
        &self,
        provider_id: &str,
        account: &CredentialAccount,
        model_alias: &str,
    ) -> Option<u64> {
        let requests_per_minute = account.admission_requests_per_minute?;
        self.0.local_admission_limiter.lock().await.preview_delay(
            &(
                provider_id.to_owned(),
                account.id.clone(),
                model_alias.to_owned(),
            ),
            requests_per_minute,
            account.admission_burst.unwrap_or(1),
            Instant::now(),
        )
    }

    pub async fn save_config(&self, config: AppConfig) -> anyhow::Result<()> {
        let mut current = self.0.config.write().await;
        persist(&self.0.config_path, &config)?;
        *current = config;
        Ok(())
    }

    pub async fn add_provider(&self, provider: Provider) -> anyhow::Result<()> {
        let mut cfg = self.config_snapshot().await;
        cfg.providers.push(provider);
        self.save_config(cfg).await
    }

    pub async fn delete_provider(&self, id: &str) -> anyhow::Result<bool> {
        let mut cfg = self.config_snapshot().await;
        let old_len = cfg.providers.len();
        cfg.providers.retain(|p| p.id != id);
        if cfg.providers.len() == old_len {
            return Ok(false);
        }
        self.save_config(cfg).await?;
        self.0.cooldowns.lock().await.remove(id);
        self.0
            .account_model_cooldowns
            .lock()
            .await
            .retain(|(provider_id, _, _), _| provider_id != id);
        self.0.quota_status.lock().await.remove(id);
        self.0
            .local_admission_limiter
            .lock()
            .await
            .remove_provider(id);
        self.0
            .account_quota_status
            .lock()
            .await
            .retain(|(provider_id, _), _| provider_id != id);
        self.purge_provider_quota_snapshots(id).await;
        Ok(true)
    }

    pub async fn add_account(
        &self,
        provider_id: &str,
        mut account: CredentialAccount,
    ) -> anyhow::Result<bool> {
        let mut cfg = self.config_snapshot().await;
        let Some(provider) = cfg.providers.iter_mut().find(|p| p.id == provider_id) else {
            return Ok(false);
        };
        provider.materialize_legacy_account();
        if provider.accounts.iter().any(|item| item.id == account.id) {
            anyhow::bail!("credential account ID already exists");
        }
        account.name = account.name.trim().to_owned();
        provider.accounts.push(account);
        self.save_config(cfg).await?;
        Ok(true)
    }

    pub async fn replace_account(
        &self,
        provider_id: &str,
        account: CredentialAccount,
    ) -> anyhow::Result<bool> {
        let mut cfg = self.config_snapshot().await;
        let Some(provider) = cfg.providers.iter_mut().find(|p| p.id == provider_id) else {
            return Ok(false);
        };
        provider.materialize_legacy_account();
        let Some(existing) = provider
            .accounts
            .iter_mut()
            .find(|item| item.id == account.id)
        else {
            return Ok(false);
        };
        let account_id = account.id.clone();
        *existing = account;
        self.save_config(cfg).await?;
        self.0
            .local_admission_limiter
            .lock()
            .await
            .remove_account(provider_id, &account_id);
        self.0
            .account_cooldowns
            .lock()
            .await
            .remove(&(provider_id.to_owned(), account_id.clone()));
        self.0
            .account_model_cooldowns
            .lock()
            .await
            .retain(|(provider, account, _), _| provider != provider_id || account != &account_id);
        self.0
            .account_quota_status
            .lock()
            .await
            .remove(&(provider_id.to_owned(), account_id.clone()));
        self.purge_account_quota_snapshot(provider_id, &account_id)
            .await;
        Ok(true)
    }

    pub async fn delete_account(
        &self,
        provider_id: &str,
        account_id: &str,
    ) -> anyhow::Result<bool> {
        let mut cfg = self.config_snapshot().await;
        let Some(provider) = cfg.providers.iter_mut().find(|p| p.id == provider_id) else {
            return Ok(false);
        };
        provider.materialize_legacy_account();
        let old_len = provider.accounts.len();
        provider.accounts.retain(|item| item.id != account_id);
        if provider.accounts.len() == old_len {
            return Ok(false);
        }
        self.save_config(cfg).await?;
        self.0
            .local_admission_limiter
            .lock()
            .await
            .remove_account(provider_id, account_id);
        self.0
            .account_cooldowns
            .lock()
            .await
            .remove(&(provider_id.to_owned(), account_id.to_owned()));
        self.0
            .account_model_cooldowns
            .lock()
            .await
            .retain(|(provider, account, _), _| provider != provider_id || account != account_id);
        self.0
            .account_quota_status
            .lock()
            .await
            .remove(&(provider_id.to_owned(), account_id.to_owned()));
        self.purge_account_quota_snapshot(provider_id, account_id)
            .await;
        Ok(true)
    }

    pub async fn set_account_selection(
        &self,
        provider_id: &str,
        selection: AccountSelection,
    ) -> anyhow::Result<bool> {
        let mut cfg = self.config_snapshot().await;
        let Some(provider) = cfg.providers.iter_mut().find(|p| p.id == provider_id) else {
            return Ok(false);
        };
        provider.account_selection = selection;
        self.save_config(cfg).await?;
        Ok(true)
    }

    pub async fn add_combo(&self, combo: ModelCombo) -> anyhow::Result<()> {
        let mut cfg = self.config_snapshot().await;
        cfg.combos.push(combo);
        self.save_config(cfg).await
    }

    pub async fn replace_combo(&self, combo: ModelCombo) -> anyhow::Result<bool> {
        let mut cfg = self.config_snapshot().await;
        let id = combo.id.clone();
        let Some(existing) = cfg.combos.iter_mut().find(|item| item.id == combo.id) else {
            return Ok(false);
        };
        *existing = combo;
        self.save_config(cfg).await?;
        self.0
            .session_sticky_targets
            .lock()
            .await
            .retain(|(combo_id, _), _| combo_id != &id);
        self.0
            .combo_rotation
            .lock()
            .await
            .retain(|(combo_id, _), _| combo_id != &id);
        Ok(true)
    }

    pub async fn delete_combo(&self, id: &str) -> anyhow::Result<bool> {
        let combo_id = id.to_owned();
        let mut cfg = self.config_snapshot().await;
        let old_len = cfg.combos.len();
        cfg.combos.retain(|combo| combo.id != id);
        if cfg.combos.len() == old_len {
            return Ok(false);
        }
        self.save_config(cfg).await?;
        self.0
            .session_sticky_targets
            .lock()
            .await
            .retain(|(stored_combo_id, _), _| stored_combo_id != &combo_id);
        self.0
            .combo_rotation
            .lock()
            .await
            .retain(|(stored_combo_id, _), _| stored_combo_id != &combo_id);
        Ok(true)
    }

    pub async fn update_settings(&self, input: SettingsInput) -> anyhow::Result<()> {
        let mut cfg = self.config_snapshot().await;
        cfg.compact_tool_output = input.compact_tool_output;
        if let Some(enabled) = input.command_aware_tool_output {
            cfg.command_aware_tool_output = enabled;
        }
        cfg.max_attempts = input.max_attempts.clamp(1, 12);
        if let Some(seconds) = input.request_timeout_seconds {
            cfg.request_timeout_seconds = seconds;
        }
        self.save_config(cfg).await
    }

    pub async fn set_monthly_budget(&self, budget: Option<f64>) -> anyhow::Result<()> {
        let mut config = self.config_snapshot().await;
        config.monthly_budget_usd = budget;
        self.save_config(config).await
    }

    pub async fn set_provider_monthly_budget(
        &self,
        provider_id: &str,
        budget: Option<f64>,
    ) -> anyhow::Result<bool> {
        let mut config = self.config_snapshot().await;
        let Some(provider) = config
            .providers
            .iter_mut()
            .find(|item| item.id == provider_id)
        else {
            return Ok(false);
        };
        provider.monthly_budget_usd = budget;
        self.save_config(config).await?;
        Ok(true)
    }

    pub async fn budget_dashboard(&self) -> anyhow::Result<Value> {
        let now = Utc::now();
        let month = now.format("%Y-%m").to_string();
        let cutoff = format!("{month}-01T00:00:00+00:00");
        let recent_cutoff = (now - chrono::Duration::days(7)).to_rfc3339();
        let config = self.config_snapshot().await;
        let db = self.0.usage_db.lock().await;
        let mut dashboard = query_analytics(&db, "month_to_date", Some(&cutoff))?;
        let spends = query_provider_spends(&db, Some(&cutoff))?;
        let recent_daily_spend = query_daily(&db, Some(&recent_cutoff))?;
        let provider_budgets = config
            .providers
            .iter()
            .map(|provider| {
                let spend = spends.get(&provider.id).cloned().unwrap_or_default();
                json!({
                    "provider_id": provider.id,
                    "provider": provider.name,
                    "tier": provider.tier,
                    "requests": spend.requests,
                    "estimated_cost_usd": spend.estimated_cost_usd,
                    "monthly_budget_usd": provider.monthly_budget_usd,
                })
            })
            .collect::<Vec<_>>();
        dashboard["month"] = json!(month);
        dashboard["timezone"] = json!("UTC");
        dashboard["monthly_budget_usd"] = json!(config.monthly_budget_usd);
        dashboard["provider_budgets"] = json!(provider_budgets);
        dashboard["recent_daily_spend"] = json!(recent_daily_spend);
        Ok(dashboard)
    }

    pub async fn candidates_for_model(&self, model: &str) -> RouteCandidates {
        self.candidates_for_request_with_output(model, &[], None)
            .await
    }
    pub async fn candidates_for_request(
        &self,
        model: &str,
        required_capabilities: &[ModelCapability],
    ) -> RouteCandidates {
        self.candidates_for_request_with_output(model, required_capabilities, None)
            .await
    }
    pub async fn candidates_for_request_with_output(
        &self,
        model: &str,
        required_capabilities: &[ModelCapability],
        requested_output_tokens: Option<u64>,
    ) -> RouteCandidates {
        let cfg = self.config_snapshot().await;
        let combo = cfg.combos.iter().find(|combo| combo.name == model).cloned();
        let is_combo = combo.is_some();
        let combo_id = combo.as_ref().map(|combo| combo.id.clone());
        let combo_strategy = combo
            .as_ref()
            .map(|combo| combo.strategy)
            .unwrap_or_default();
        let combo_sticky_limit = combo.as_ref().map(|combo| combo.sticky_limit).unwrap_or(1);
        let mut all: Vec<(Provider, ModelMapping)> = if let Some(combo) = combo {
            let fusion_judge_index = if combo.strategy == ComboStrategy::Fusion {
                combo.targets.iter().rposition(|target| target.enabled)
            } else {
                None
            };
            combo
                .targets
                .into_iter()
                .enumerate()
                .filter(|(index, target)| {
                    target.enabled
                        && (combo.strategy != ComboStrategy::Strict || *index == 0)
                        && (combo.strategy != ComboStrategy::Fusion
                            || Some(*index) != fusion_judge_index)
                })
                .filter_map(|target| {
                    let provider = cfg
                        .providers
                        .iter()
                        .find(|provider| provider.id == target.1.provider_id && provider.enabled)?;
                    let mapping = provider
                        .models
                        .iter()
                        .find(|mapping| mapping.alias == target.1.model_alias)?;
                    Some((provider.clone(), mapping.clone()))
                })
                .collect()
        } else {
            cfg.providers
                .into_iter()
                .filter(|provider| provider.enabled)
                .filter_map(|provider| {
                    provider
                        .models
                        .iter()
                        .find(|mapping| mapping.alias == model)
                        .cloned()
                        .map(|mapping| (provider, mapping))
                })
                .collect()
        };
        let configured = !all.is_empty();
        let mut capability_excluded = 0;
        if !required_capabilities.is_empty() {
            let configured_candidates = all.len();
            all.retain(|(_, mapping)| {
                model_capability_rank(mapping, required_capabilities).is_some()
            });
            capability_excluded = configured_candidates - all.len();
            all.sort_by_key(|(_, mapping)| {
                model_capability_rank(mapping, required_capabilities).unwrap_or(0)
            });
        }
        let mut capacity_excluded = 0;
        if let Some(requested_output_tokens) = requested_output_tokens {
            let before_capacity_filter = all.len();
            all.retain(|(_, mapping)| {
                mapping
                    .max_output_tokens
                    .is_none_or(|capacity| requested_output_tokens <= u64::from(capacity))
            });
            capacity_excluded = before_capacity_filter - all.len();
        }
        let mut budget_limited = 0;
        let mut budget_unknown = 0;
        if all
            .iter()
            .any(|(provider, _)| provider.monthly_budget_usd.is_some())
        {
            let now = Utc::now();
            let month = now.format("%Y-%m").to_string();
            let cutoff = format!("{month}-01T00:00:00+00:00");
            let spends = {
                let db = self.0.usage_db.lock().await;
                query_provider_spends(&db, Some(&cutoff))
            };
            match spends {
                Ok(spends) => {
                    all.retain(|(provider, _)| {
                        let Some(limit) = provider.monthly_budget_usd else {
                            return true;
                        };
                        let spend = spends
                            .get(&provider.id)
                            .map(|item| item.estimated_cost_usd)
                            .unwrap_or(Some(0.0));
                        match spend {
                            Some(value) if value < limit => true,
                            Some(value) => {
                                budget_limited += 1;
                                tracing::info!(provider = %provider.name, spend_usd = value, limit_usd = limit, "provider excluded by monthly spending cap");
                                false
                            }
                            None => {
                                budget_unknown += 1;
                                tracing::warn!(provider = %provider.name, "provider excluded because capped monthly spend is unavailable");
                                false
                            }
                        }
                    });
                }
                Err(db_error) => {
                    tracing::error!(%db_error, "cannot verify provider caps; capped providers will be skipped");
                    let capped = all
                        .iter()
                        .filter(|(provider, _)| provider.monthly_budget_usd.is_some())
                        .count();
                    budget_unknown += capped;
                    all.retain(|(provider, _)| provider.monthly_budget_usd.is_none());
                }
            }
        }

        if !is_combo {
            all.sort_by(|a, b| {
                model_capability_rank(&a.1, required_capabilities)
                    .cmp(&model_capability_rank(&b.1, required_capabilities))
                    .then(
                        a.0.tier
                            .cmp(&b.0.tier)
                            .then(a.0.priority.cmp(&b.0.priority))
                            .then(a.0.id.cmp(&b.0.id)),
                    )
            });
        }

        let mut quota_excluded = 0;
        let mut quota_retry_after_seconds = None;
        let smart_quotas = if combo_strategy == ComboStrategy::Smart {
            self.0.quota_status.lock().await.clone()
        } else {
            HashMap::new()
        };
        let quota_now = Utc::now();
        if combo_strategy == ComboStrategy::Smart {
            let eligible_before_quota = all.len();
            all.retain(|(provider, _)| {
                let Some(status) = smart_quotas
                    .get(&provider.id)
                    .filter(|status| !status.is_stale_at(quota_now))
                else {
                    return true;
                };
                let Some(retry_after) = status.exhaustion_retry_after(quota_now) else {
                    return true;
                };
                quota_excluded += 1;
                let seconds = ceil_seconds(retry_after);
                quota_retry_after_seconds = Some(
                    quota_retry_after_seconds.map_or(seconds, |current: u64| current.min(seconds)),
                );
                false
            });
            if quota_excluded != eligible_before_quota {
                quota_retry_after_seconds = None;
            }
        }

        if quota_excluded > 0 {
            tracing::debug!(
                model,
                excluded_targets = quota_excluded,
                "smart combo targets skipped for exhausted generic provider quota"
            );
        }

        if combo_strategy == ComboStrategy::Smart && all.len() > 1 {
            let cutoff = (Utc::now() - chrono::Duration::days(7)).to_rfc3339();
            let metrics = {
                let db = self.0.usage_db.lock().await;
                query_combo_route_metrics(&db, model, &cutoff)
            };
            match metrics {
                Ok(metrics) => all.sort_by(|(left, left_mapping), (right, right_mapping)| {
                    model_capability_rank(left_mapping, required_capabilities)
                        .cmp(&model_capability_rank(right_mapping, required_capabilities))
                        .then_with(|| {
                            compare_combo_route_metrics(
                                metrics.get(&left.id),
                                metrics.get(&right.id),
                            )
                        })
                        .then_with(|| {
                            compare_combo_quota_scores(
                                smart_quotas.get(&left.id),
                                smart_quotas.get(&right.id),
                                quota_now,
                            )
                        })
                }),
                Err(db_error) => {
                    tracing::warn!(%db_error, model, "smart combo routing metrics unavailable; preserving configured target order");
                }
            }
        }

        if combo_strategy == ComboStrategy::RoundRobin
            && let Some(combo_id) = combo_id
        {
            let mut rotation = self.0.combo_rotation.lock().await;
            let mut index = 0;
            while index < all.len() {
                let rank = model_capability_rank(&all[index].1, required_capabilities).unwrap_or(0);
                let mut end = index + 1;
                while end < all.len()
                    && model_capability_rank(&all[end].1, required_capabilities).unwrap_or(0)
                        == rank
                {
                    end += 1;
                }
                let group_len = end - index;
                if group_len > 1 {
                    let key = (combo_id.clone(), rank);
                    let start = next_combo_rotation_index(
                        &mut rotation,
                        key,
                        group_len,
                        combo_sticky_limit,
                    );
                    all[index..end].rotate_left(start);
                }
                index = end;
            }
        }

        let now = Instant::now();
        let cooldowns = self.0.cooldowns.lock().await;
        let mut candidates = Vec::with_capacity(all.len());
        let mut earliest_retry = None;
        for (provider, mapping) in all {
            if let Some(cooldown) = cooldowns
                .get(&provider.id)
                .filter(|cooldown| cooldown.until > now)
            {
                let seconds = ceil_seconds(cooldown.until.saturating_duration_since(now));
                earliest_retry =
                    Some(earliest_retry.map_or(seconds, |current: u64| current.min(seconds)));
            } else {
                candidates.push((provider, mapping));
            }
        }
        drop(cooldowns);

        if !is_combo {
            // Round-robin only among peers at the same tier/priority, preserving fallback order.
            let mut index = 0;
            while index < candidates.len() {
                let capability_rank =
                    model_capability_rank(&candidates[index].1, required_capabilities).unwrap_or(0);
                let key = format!(
                    "{model}:{capability_rank}:{:?}:{}",
                    candidates[index].0.tier, candidates[index].0.priority,
                );
                let mut end = index + 1;
                while end < candidates.len()
                    && model_capability_rank(&candidates[end].1, required_capabilities).unwrap_or(0)
                        == capability_rank
                    && candidates[end].0.tier == candidates[index].0.tier
                    && candidates[end].0.priority == candidates[index].0.priority
                {
                    end += 1;
                }
                let group_len = end - index;
                if group_len > 1 {
                    let mut rotation = self.0.rotation.lock().await;
                    let start = *rotation.entry(key.clone()).or_insert(0) % group_len;
                    candidates[index..end].rotate_left(start);
                    let counter = rotation
                        .get_mut(&key)
                        .expect("rotation entry was just inserted");
                    *counter = (*counter + 1) % group_len;
                }
                index = end;
            }
        }
        RouteCandidates {
            retry_after_seconds: candidates
                .is_empty()
                .then(|| {
                    [earliest_retry, quota_retry_after_seconds]
                        .into_iter()
                        .flatten()
                        .min()
                })
                .flatten(),
            candidates,
            configured,
            capability_excluded,
            capacity_excluded,
            is_combo,
            quota_retry_after_seconds,
            budget_limited,
            budget_unknown,
        }
    }

    pub async fn account_candidates(
        &self,
        provider: &Provider,
    ) -> (Vec<CredentialAccount>, Option<u64>) {
        self.account_candidates_scoped(provider, None, None).await
    }
    pub async fn account_candidates_for_model_and_access(
        &self,
        provider: &Provider,
        model_alias: &str,
        access: &ApiRequestAccess,
    ) -> (Vec<CredentialAccount>, Option<u64>) {
        self.account_candidates_scoped(provider, Some(model_alias), Some(access))
            .await
    }
    async fn account_candidates_scoped(
        &self,
        provider: &Provider,
        model_alias: Option<&str>,
        access: Option<&ApiRequestAccess>,
    ) -> (Vec<CredentialAccount>, Option<u64>) {
        let now = Instant::now();
        let quota_now = Utc::now();
        let mut eligible = Vec::new();
        let mut earliest_retry = None;
        let quotas = self.0.account_quota_status.lock().await.clone();
        let mut model_cooldowns = self.0.account_model_cooldowns.lock().await;
        model_cooldowns.retain(|_, cooldown| {
            now.saturating_duration_since(cooldown.last_failure) < ACCOUNT_MODEL_BACKOFF_RETENTION
        });
        let cooldowns = self.0.account_cooldowns.lock().await;
        for account in provider
            .credential_accounts()
            .into_iter()
            .filter(|account| {
                account.enabled
                    && access.is_none_or(|access| access.allows_account(&provider.id, &account.id))
            })
        {
            let key = (provider.id.clone(), account.id.clone());
            let quota_retry = quotas
                .get(&key)
                .filter(|quota| !quota.is_stale_at(quota_now))
                .and_then(|quota| quota.exhaustion_retry_after(quota_now))
                .map(ceil_seconds);
            let cooldown_retry = cooldowns
                .get(&key)
                .filter(|cooldown| cooldown.until > now)
                .map(|cooldown| ceil_seconds(cooldown.until.saturating_duration_since(now)));
            let model_retry = model_alias.and_then(|alias| {
                model_cooldowns
                    .get(&(provider.id.clone(), account.id.clone(), alias.to_owned()))
                    .filter(|cooldown| cooldown.until > now)
                    .map(|cooldown| {
                        ceil_seconds(cooldown.until.saturating_duration_since(now)).max(1)
                    })
            });
            let retry = [quota_retry, cooldown_retry, model_retry]
                .into_iter()
                .flatten()
                .max();
            if let Some(seconds) = retry {
                earliest_retry =
                    Some(earliest_retry.map_or(seconds, |current: u64| current.min(seconds)));
            } else {
                eligible.push(account);
            }
        }
        drop(cooldowns);
        drop(model_cooldowns);

        match provider.account_selection {
            AccountSelection::Priority => {
                eligible.sort_by(|a, b| a.priority.cmp(&b.priority).then(a.id.cmp(&b.id)))
            }
            AccountSelection::RoundRobin => {
                if eligible.len() > 1 {
                    let mut rotation = self.0.rotation.lock().await;
                    let key = access
                        .and_then(ApiRequestAccess::account_scope_key)
                        .map_or_else(
                            || format!("accounts:{}", provider.id),
                            |key_id| format!("accounts:{}:key:{key_id}", provider.id),
                        );
                    let start = *rotation.entry(key.clone()).or_insert(0) % eligible.len();
                    eligible.rotate_left(start);
                    let counter = rotation
                        .get_mut(&key)
                        .expect("rotation entry was just inserted");
                    *counter = (*counter + 1) % eligible.len();
                }
            }
        }
        (eligible, earliest_retry)
    }

    pub async fn find_provider(&self, id: &str) -> Option<Provider> {
        self.0
            .config
            .read()
            .await
            .providers
            .iter()
            .find(|p| p.id == id)
            .cloned()
    }

    pub async fn replace_provider(&self, provider: Provider) -> anyhow::Result<()> {
        let mut cfg = self.config_snapshot().await;
        if let Some(existing) = cfg.providers.iter_mut().find(|p| p.id == provider.id) {
            *existing = provider;
        }
        self.save_config(cfg).await
    }

    pub async fn update_provider_oauth_account_if_setup_matches(
        &self,
        provider_id: &str,
        account_id: &str,
        expected_setup: &OAuthConfig,
        mut updated_oauth: OAuthConfig,
    ) -> anyhow::Result<bool> {
        let mut current = self.0.config.write().await;
        let mut next = current.clone();
        let Some(provider) = next
            .providers
            .iter_mut()
            .find(|provider| provider.id == provider_id)
        else {
            return Ok(false);
        };
        provider.materialize_legacy_account();
        let Some(account) = provider
            .accounts
            .iter_mut()
            .find(|account| account.id == account_id)
        else {
            return Ok(false);
        };
        let Some(current_oauth) = account.oauth.as_ref() else {
            return Ok(false);
        };
        if !current_oauth.same_setup(expected_setup) {
            return Ok(false);
        }
        if updated_oauth.refresh_token == expected_setup.refresh_token {
            updated_oauth.refresh_token = current_oauth.refresh_token.clone();
        }
        account.oauth = Some(updated_oauth);
        persist(&self.0.config_path, &next)?;
        *current = next;
        Ok(true)
    }

    pub async fn update_provider_oauth_account_if_snapshot_matches(
        &self,
        provider_id: &str,
        account_id: &str,
        expected_oauth: &OAuthConfig,
        updated_oauth: OAuthConfig,
    ) -> anyhow::Result<bool> {
        let mut current = self.0.config.write().await;
        let mut next = current.clone();
        let Some(provider) = next
            .providers
            .iter_mut()
            .find(|provider| provider.id == provider_id)
        else {
            return Ok(false);
        };
        provider.materialize_legacy_account();
        let Some(account) = provider
            .accounts
            .iter_mut()
            .find(|account| account.id == account_id)
        else {
            return Ok(false);
        };
        let Some(current_oauth) = account.oauth.as_ref() else {
            return Ok(false);
        };
        if !current_oauth.same_setup(expected_oauth)
            || current_oauth.access_token != expected_oauth.access_token
            || current_oauth.refresh_token != expected_oauth.refresh_token
            || current_oauth.expires_at != expected_oauth.expires_at
            || current_oauth.refresh_status != expected_oauth.refresh_status
        {
            return Ok(false);
        }
        account.oauth = Some(updated_oauth);
        persist(&self.0.config_path, &next)?;
        *current = next;
        Ok(true)
    }

    pub async fn record(&self, event: UsageEvent) {
        let mut metrics = self.0.metrics.lock().await;
        metrics.requests += 1;
        if event.outcome == "success" {
            metrics.succeeded += 1;
        } else {
            metrics.failed += 1;
        }
        metrics.input_tokens += event.input_tokens;
        metrics.output_tokens += event.output_tokens;
        metrics.recent.push_front(event.clone());
        let mut retained_request_ids = HashSet::new();
        for recent in &metrics.recent {
            if retained_request_ids.len() == 200 {
                break;
            }
            retained_request_ids.insert(recent.request_id.clone());
        }
        metrics
            .recent
            .retain(|recent| retained_request_ids.contains(&recent.request_id));
        drop(metrics);
        let db = self.0.usage_db.lock().await;
        if let Err(error) = insert_usage_event(&db, &event) {
            tracing::warn!(%error, "could not persist usage event");
        }
    }

    pub async fn update_stream_usage(&self, request_id: &str, provider: &str, usage: TokenUsage) {
        let db = self.0.usage_db.lock().await;
        let updated = match update_usage_tokens(&db, request_id, provider, usage) {
            Ok(updated) => updated,
            Err(error) => {
                tracing::warn!(%error, "could not persist streaming token usage");
                return;
            }
        };
        drop(db);
        if updated == 0 {
            tracing::warn!("stream usage did not match a successful request record");
            return;
        }

        let mut metrics = self.0.metrics.lock().await;
        let previous = metrics.recent.iter().position(|event| {
            event.request_id == request_id
                && event.provider == provider
                && event.outcome == "success"
        });
        let (previous_input, previous_output) = if let Some(index) = previous {
            let event = &mut metrics.recent[index];
            let previous = (event.input_tokens, event.output_tokens);
            event.input_tokens = usage.input_tokens;
            event.output_tokens = usage.output_tokens;
            event.input_tokens_reported = usage.input_tokens_reported;
            event.output_tokens_reported = usage.output_tokens_reported;
            event.cached_input_tokens = usage.cached_input_tokens;
            event.cache_creation_input_tokens = usage.cache_creation_input_tokens;
            event.reasoning_output_tokens = usage.reasoning_output_tokens;
            previous
        } else {
            (0, 0)
        };
        metrics.input_tokens = metrics
            .input_tokens
            .saturating_sub(previous_input)
            .saturating_add(usage.input_tokens);
        metrics.output_tokens = metrics
            .output_tokens
            .saturating_sub(previous_output)
            .saturating_add(usage.output_tokens);
    }

    pub async fn update_stream_failure(&self, request_id: &str, provider: &str, duration_ms: u64) {
        let db = self.0.usage_db.lock().await;
        let updated = match update_usage_stream_failure(&db, request_id, provider, duration_ms) {
            Ok(updated) => updated,
            Err(error) => {
                tracing::warn!(%error, "could not persist streaming failure");
                return;
            }
        };
        drop(db);
        if updated == 0 {
            tracing::warn!("stream failure did not match a successful request record");
            return;
        }

        let mut metrics = self.0.metrics.lock().await;
        metrics.succeeded = metrics.succeeded.saturating_sub(1);
        metrics.failed = metrics.failed.saturating_add(1);
        if let Some(event) = metrics.recent.iter_mut().find(|event| {
            event.request_id == request_id
                && event.provider == provider
                && event.outcome == "success"
        }) {
            event.outcome = "failure".to_owned();
            event.failure_kind = Some("stream_error".to_owned());
            event.duration_ms = event.duration_ms.max(duration_ms);
        }
    }

    pub async fn overview(&self) -> serde_json::Value {
        let cfg = self.config_snapshot().await;
        let fallback_totals = {
            let metrics = self.0.metrics.lock().await;
            UsageTotals {
                requests: metrics.requests,
                succeeded: metrics.succeeded,
                failed: metrics.failed,
                input_tokens: metrics.input_tokens,
                output_tokens: metrics.output_tokens,
                ..UsageTotals::default()
            }
        };
        let totals = {
            let db = self.0.usage_db.lock().await;
            match query_totals(&db, None) {
                Ok(totals) => totals,
                Err(error) => {
                    tracing::warn!(%error, "could not read persistent usage totals");
                    fallback_totals
                }
            }
        };
        let mut model_names = std::collections::HashSet::new();
        for provider in cfg.providers.iter().filter(|provider| provider.enabled) {
            model_names.extend(provider.models.iter().map(|model| model.alias.clone()));
        }
        for combo in &cfg.combos {
            if combo_has_routable_targets(combo, |target| {
                cfg.providers.iter().any(|provider| {
                    provider.id == target.provider_id
                        && provider.enabled
                        && provider
                            .models
                            .iter()
                            .any(|model| model.alias == target.model_alias)
                })
            }) {
                model_names.insert(combo.name.clone());
            }
        }
        serde_json::json!({
            "requests": totals.requests,
            "succeeded": totals.succeeded,
            "failed": totals.failed,
            "input_tokens": totals.input_tokens,
            "output_tokens": totals.output_tokens,
            "cached_input_tokens": totals.cached_input_tokens,
            "cached_input_reported_events": totals.cached_input_reported_events,
            "cache_creation_input_tokens": totals.cache_creation_input_tokens,
            "cache_creation_input_reported_events": totals.cache_creation_input_reported_events,
            "reasoning_output_tokens": totals.reasoning_output_tokens,
            "reasoning_output_reported_events": totals.reasoning_output_reported_events,
            "provider_count": cfg.providers.iter().filter(|p| p.enabled).count(),
            "model_count": model_names.len(),
            "uptime_seconds": self.0.started.elapsed().as_secs(),
            "compact_tool_output": cfg.compact_tool_output,
            "command_aware_tool_output": cfg.command_aware_tool_output,
            "max_attempts": cfg.max_attempts,
            "request_timeout_seconds": cfg.request_timeout_seconds,
        })
    }

    pub async fn recent_events(&self) -> Vec<UsageEvent> {
        let db = self.0.usage_db.lock().await;
        match query_recent_events(&db) {
            Ok(events) => events,
            Err(error) => {
                tracing::warn!(%error, "could not read persistent usage events");
                self.0.metrics.lock().await.recent.iter().cloned().collect()
            }
        }
    }

    pub async fn analytics(&self, period: &str) -> anyhow::Result<Value> {
        let cutoff = match period {
            "24h" => Some((Utc::now() - chrono::Duration::hours(24)).to_rfc3339()),
            "7d" => Some((Utc::now() - chrono::Duration::days(7)).to_rfc3339()),
            "30d" => Some((Utc::now() - chrono::Duration::days(30)).to_rfc3339()),
            "all" => None,
            _ => anyhow::bail!("unsupported analytics period"),
        };
        let db = self.0.usage_db.lock().await;
        query_analytics(&db, period, cutoff.as_deref())
    }

    pub async fn latency(&self, period: &str) -> anyhow::Result<Value> {
        let cutoff = match period {
            "24h" => Some((Utc::now() - chrono::Duration::hours(24)).to_rfc3339()),
            "7d" => Some((Utc::now() - chrono::Duration::days(7)).to_rfc3339()),
            "30d" => Some((Utc::now() - chrono::Duration::days(30)).to_rfc3339()),
            "all" => None,
            _ => anyhow::bail!("unsupported latency period"),
        };
        let db = self.0.usage_db.lock().await;
        query_latency(&db, period, cutoff.as_deref())
    }

    pub async fn model_prices(&self) -> anyhow::Result<Vec<ModelPrice>> {
        let db = self.0.usage_db.lock().await;
        query_model_prices(&db).map_err(Into::into)
    }

    pub async fn save_model_price(&self, price: ModelPrice) -> anyhow::Result<()> {
        let db = self.0.usage_db.lock().await;
        db.execute(
            "INSERT INTO model_prices (model, input_usd_per_million, output_usd_per_million)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(model) DO UPDATE SET
                 input_usd_per_million = excluded.input_usd_per_million,
                 output_usd_per_million = excluded.output_usd_per_million",
            params![
                price.model,
                price.input_usd_per_million,
                price.output_usd_per_million
            ],
        )?;
        Ok(())
    }

    pub async fn delete_model_price(&self, model: &str) -> anyhow::Result<bool> {
        let db = self.0.usage_db.lock().await;
        Ok(db.execute("DELETE FROM model_prices WHERE model = ?1", params![model])? > 0)
    }

    pub async fn mark_provider_failure(&self, provider_id: &str, retry_after: Option<Duration>) {
        let mut cooldowns = self.0.cooldowns.lock().await;
        let cooldown =
            cooldowns
                .entry(provider_id.to_owned())
                .or_insert_with(|| ProviderCooldown {
                    failures: 0,
                    until: Instant::now(),
                });
        cooldown.failures = cooldown.failures.saturating_add(1).min(16);
        let requested = retry_after.unwrap_or_else(|| cooldown_backoff(cooldown.failures));
        let delay = if requested < Duration::from_secs(1) {
            Duration::from_secs(1)
        } else if requested > Duration::from_secs(300) {
            Duration::from_secs(300)
        } else {
            requested
        };
        cooldown.until = Instant::now() + delay;
    }

    pub async fn mark_provider_success(&self, provider_id: &str) {
        self.0.cooldowns.lock().await.remove(provider_id);
    }

    pub async fn provider_runtime_status(&self, provider_id: &str) -> ProviderRuntimeStatus {
        let now = Instant::now();
        let cooldowns = self.0.cooldowns.lock().await;
        cooldowns
            .get(provider_id)
            .map(|cooldown| ProviderRuntimeStatus {
                cooldown_remaining_seconds: (cooldown.until > now)
                    .then(|| ceil_seconds(cooldown.until.saturating_duration_since(now))),
                consecutive_failures: cooldown.failures,
            })
            .unwrap_or_default()
    }

    pub async fn mark_account_failure(
        &self,
        provider_id: &str,
        account_id: &str,
        retry_after: Option<Duration>,
    ) {
        let mut cooldowns = self.0.account_cooldowns.lock().await;
        let cooldown = cooldowns
            .entry((provider_id.to_owned(), account_id.to_owned()))
            .or_insert_with(|| ProviderCooldown {
                failures: 0,
                until: Instant::now(),
            });
        cooldown.failures = cooldown.failures.saturating_add(1).min(16);
        let requested = retry_after.unwrap_or_else(|| cooldown_backoff(cooldown.failures));
        let delay = requested.clamp(Duration::from_secs(1), Duration::from_secs(300));
        cooldown.until = Instant::now() + delay;
    }

    pub async fn mark_account_model_failure(
        &self,
        provider_id: &str,
        account_id: &str,
        model_alias: &str,
        cooldown: Duration,
    ) {
        if model_alias.is_empty() {
            return;
        }
        let now = Instant::now();
        let delay = cooldown.clamp(Duration::from_secs(1), ACCOUNT_MODEL_COOLDOWN_MAX);
        let key = (
            provider_id.to_owned(),
            account_id.to_owned(),
            model_alias.to_owned(),
        );
        let mut locks = self.0.account_model_cooldowns.lock().await;
        locks.retain(|_, entry| {
            now.saturating_duration_since(entry.last_failure) < ACCOUNT_MODEL_BACKOFF_RETENTION
        });
        if !locks.contains_key(&key)
            && locks.len() >= ACCOUNT_MODEL_COOLDOWN_LIMIT
            && let Some(earliest) = locks
                .iter()
                .min_by_key(|(_, entry)| entry.until)
                .map(|(key, _)| key.clone())
        {
            locks.remove(&earliest);
        }
        let entry = locks.entry(key).or_insert(AccountModelCooldown {
            failures: 0,
            until: now,
            last_failure: now,
        });
        entry.until = now + delay;
        entry.last_failure = now;
    }
    pub async fn mark_account_model_quota_failure(
        &self,
        provider_id: &str,
        account_id: &str,
        model_alias: &str,
        retry_after: Option<Duration>,
    ) -> Duration {
        self.mark_account_model_quota_failure_with_cap(
            provider_id,
            account_id,
            model_alias,
            retry_after,
            ACCOUNT_MODEL_BACKOFF_MAX,
        )
        .await
    }

    pub async fn mark_account_model_quota_reset(
        &self,
        provider_id: &str,
        account_id: &str,
        model_alias: &str,
        reset_after: Duration,
    ) -> Duration {
        self.mark_account_model_quota_failure_with_cap(
            provider_id,
            account_id,
            model_alias,
            Some(reset_after),
            ACCOUNT_MODEL_PROVIDER_RESET_MAX,
        )
        .await
    }

    async fn mark_account_model_quota_failure_with_cap(
        &self,
        provider_id: &str,
        account_id: &str,
        model_alias: &str,
        retry_after: Option<Duration>,
        max_delay: Duration,
    ) -> Duration {
        if model_alias.is_empty() {
            return Duration::ZERO;
        }
        let now = Instant::now();
        let key = (
            provider_id.to_owned(),
            account_id.to_owned(),
            model_alias.to_owned(),
        );
        let mut locks = self.0.account_model_cooldowns.lock().await;
        locks.retain(|_, entry| {
            now.saturating_duration_since(entry.last_failure) < ACCOUNT_MODEL_BACKOFF_RETENTION
        });
        if !locks.contains_key(&key)
            && locks.len() >= ACCOUNT_MODEL_COOLDOWN_LIMIT
            && let Some(earliest) = locks
                .iter()
                .min_by_key(|(_, entry)| entry.until)
                .map(|(key, _)| key.clone())
        {
            locks.remove(&earliest);
        }
        let entry = locks.entry(key).or_insert(AccountModelCooldown {
            failures: 0,
            until: now,
            last_failure: now,
        });
        entry.failures = entry
            .failures
            .saturating_add(1)
            .min(ACCOUNT_MODEL_BACKOFF_MAX_LEVEL);
        let exponent = entry
            .failures
            .saturating_sub(1)
            .min(ACCOUNT_MODEL_BACKOFF_MAX_LEVEL - 1);
        let requested = retry_after.unwrap_or_else(|| {
            ACCOUNT_MODEL_BACKOFF_BASE
                .checked_mul(1_u32 << exponent)
                .unwrap_or(ACCOUNT_MODEL_BACKOFF_MAX)
        });
        let delay = requested.clamp(Duration::from_secs(1), max_delay);
        entry.until = now + delay;
        entry.last_failure = now;
        delay
    }

    pub async fn mark_account_model_success(
        &self,
        provider_id: &str,
        account_id: &str,
        model_alias: &str,
    ) {
        self.0.account_model_cooldowns.lock().await.remove(&(
            provider_id.to_owned(),
            account_id.to_owned(),
            model_alias.to_owned(),
        ));
    }

    pub async fn account_model_cooldown_remaining_seconds(
        &self,
        provider_id: &str,
        account_id: &str,
        model_alias: &str,
    ) -> Option<u64> {
        let now = Instant::now();
        let mut locks = self.0.account_model_cooldowns.lock().await;
        locks.retain(|_, entry| {
            now.saturating_duration_since(entry.last_failure) < ACCOUNT_MODEL_BACKOFF_RETENTION
        });
        locks
            .get(&(
                provider_id.to_owned(),
                account_id.to_owned(),
                model_alias.to_owned(),
            ))
            .filter(|entry| entry.until > now)
            .map(|entry| ceil_seconds(entry.until.saturating_duration_since(now)).max(1))
    }

    pub async fn mark_account_success(&self, provider_id: &str, account_id: &str) {
        self.0
            .account_cooldowns
            .lock()
            .await
            .remove(&(provider_id.to_owned(), account_id.to_owned()));
    }

    pub async fn account_runtime_status(
        &self,
        provider_id: &str,
        account_id: &str,
    ) -> ProviderRuntimeStatus {
        let now = Instant::now();
        self.0
            .account_cooldowns
            .lock()
            .await
            .get(&(provider_id.to_owned(), account_id.to_owned()))
            .map(|cooldown| ProviderRuntimeStatus {
                cooldown_remaining_seconds: (cooldown.until > now)
                    .then(|| ceil_seconds(cooldown.until.saturating_duration_since(now))),
                consecutive_failures: cooldown.failures,
            })
            .unwrap_or_default()
    }

    pub async fn observe_provider_quota(
        &self,
        provider_id: &str,
        headers: &reqwest::header::HeaderMap,
    ) {
        let snapshot = {
            let mut statuses = self.0.quota_status.lock().await;
            let status = statuses.entry(provider_id.to_owned()).or_default();
            let updated = status.observe_headers(headers, Utc::now());
            let snapshot = updated.then(|| status.clone());
            if !updated && status.is_empty() {
                statuses.remove(provider_id);
            }
            snapshot
        };
        if let Some(snapshot) = snapshot {
            self.persist_quota_snapshot(QUOTA_PROVIDER_SCOPE, provider_id, "", &snapshot)
                .await;
        }
    }

    pub async fn provider_quota_status(&self, provider_id: &str) -> Option<QuotaStatusView> {
        self.0
            .quota_status
            .lock()
            .await
            .get(provider_id)
            .map(|status| status.view(Utc::now()))
    }

    pub async fn observe_account_quota(
        &self,
        provider_id: &str,
        account_id: &str,
        headers: &reqwest::header::HeaderMap,
    ) {
        let key = (provider_id.to_owned(), account_id.to_owned());
        let snapshot = {
            let mut statuses = self.0.account_quota_status.lock().await;
            let status = statuses.entry(key.clone()).or_default();
            let updated = status.observe_headers(headers, Utc::now());
            let snapshot = updated.then(|| status.clone());
            if !updated && status.is_empty() {
                statuses.remove(&key);
            }
            snapshot
        };
        if let Some(snapshot) = snapshot {
            self.persist_quota_snapshot(QUOTA_ACCOUNT_SCOPE, provider_id, account_id, &snapshot)
                .await;
        }
    }

    pub async fn account_quota_status(
        &self,
        provider_id: &str,
        account_id: &str,
    ) -> Option<QuotaStatusView> {
        self.0
            .account_quota_status
            .lock()
            .await
            .get(&(provider_id.to_owned(), account_id.to_owned()))
            .map(|status| status.view(Utc::now()))
    }

    async fn persist_quota_snapshot(
        &self,
        scope: &str,
        provider_id: &str,
        account_id: &str,
        status: &QuotaStatus,
    ) {
        let db = self.0.usage_db.lock().await;
        if let Err(error) = upsert_quota_snapshot(&db, scope, provider_id, account_id, status) {
            tracing::warn!(%error, scope, provider_id, account_id, "could not persist quota snapshot");
        }
    }

    async fn purge_provider_quota_snapshots(&self, provider_id: &str) {
        let db = self.0.usage_db.lock().await;
        if let Err(error) = delete_quota_snapshots_for_provider(&db, provider_id) {
            tracing::warn!(%error, provider_id, "could not remove provider quota snapshots");
        }
    }

    async fn purge_account_quota_snapshot(&self, provider_id: &str, account_id: &str) {
        let db = self.0.usage_db.lock().await;
        if let Err(error) = delete_account_quota_snapshot(&db, provider_id, account_id) {
            tracing::warn!(%error, provider_id, account_id, "could not remove account quota snapshot");
        }
    }
}

fn query_combo_route_metrics(
    connection: &Connection,
    model: &str,
    cutoff: &str,
) -> rusqlite::Result<HashMap<String, ComboRouteMetric>> {
    let mut statement = connection.prepare(
        "WITH filtered AS (
             SELECT provider_id, outcome, duration_ms
             FROM usage_events
             WHERE model = ?1 AND at >= ?2 AND provider_id <> ''
         ),
         summary AS (
             SELECT provider_id, COUNT(*) AS attempts,
                    SUM(CASE WHEN outcome = 'success' THEN 1 ELSE 0 END) AS successes
             FROM filtered GROUP BY provider_id
         ),
         ranked AS (
             SELECT provider_id, duration_ms,
                    ROW_NUMBER() OVER (PARTITION BY provider_id ORDER BY duration_ms) AS sample_rank,
                    COUNT(*) OVER (PARTITION BY provider_id) AS sample_count
             FROM filtered WHERE outcome = 'success' AND duration_ms > 0
         ),
         percentiles AS (
             SELECT provider_id,
                    MAX(CASE WHEN sample_rank = ((sample_count * 95 + 99) / 100)
                             THEN duration_ms END) AS p95_success_ms
             FROM ranked GROUP BY provider_id
         )
         SELECT summary.provider_id, summary.attempts, summary.successes,
                percentiles.p95_success_ms
         FROM summary LEFT JOIN percentiles USING (provider_id)",
    )?;
    statement
        .query_map(params![model, cutoff], |row| {
            Ok((
                row.get::<_, String>(0)?,
                ComboRouteMetric {
                    attempts: from_db_integer(row.get(1)?),
                    successes: from_db_integer(row.get(2)?),
                    p95_success_ms: row.get::<_, Option<i64>>(3)?.map(from_db_integer),
                },
            ))
        })?
        .collect()
}

fn compare_combo_route_metrics(
    left: Option<&ComboRouteMetric>,
    right: Option<&ComboRouteMetric>,
) -> Ordering {
    let left_confidence = left.map_or(0.0, |metric| {
        wilson_lower_bound(metric.successes, metric.attempts)
    });
    let right_confidence = right.map_or(0.0, |metric| {
        wilson_lower_bound(metric.successes, metric.attempts)
    });
    right_confidence.total_cmp(&left_confidence).then_with(|| {
        match (
            left.and_then(|metric| metric.p95_success_ms),
            right.and_then(|metric| metric.p95_success_ms),
        ) {
            (Some(left_ms), Some(right_ms)) => left_ms.cmp(&right_ms),
            _ => Ordering::Equal,
        }
    })
}

fn compare_combo_quota_scores(
    left: Option<&QuotaStatus>,
    right: Option<&QuotaStatus>,
    now: DateTime<Utc>,
) -> Ordering {
    let left = combo_quota_score(left, now);
    let right = combo_quota_score(right, now);
    right
        .has_remaining
        .cmp(&left.has_remaining)
        .then_with(
            || match (left.remaining_fraction, right.remaining_fraction) {
                (Some(left), Some(right)) => right.total_cmp(&left),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => Ordering::Equal,
            },
        )
        .then_with(
            || match (left.reset_after_seconds, right.reset_after_seconds) {
                (Some(left), Some(right)) => left.cmp(&right),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => Ordering::Equal,
            },
        )
}

struct ComboQuotaScore {
    has_remaining: bool,
    remaining_fraction: Option<f64>,
    reset_after_seconds: Option<i64>,
}

fn combo_quota_score(status: Option<&QuotaStatus>, now: DateTime<Utc>) -> ComboQuotaScore {
    let Some(status) = status.filter(|status| !status.is_stale_at(now)) else {
        return ComboQuotaScore {
            has_remaining: false,
            remaining_fraction: None,
            reset_after_seconds: None,
        };
    };
    let remaining = status.remaining.filter(|remaining| *remaining > 0);
    let limit = status.limit.filter(|limit| *limit > 0);
    ComboQuotaScore {
        has_remaining: remaining.is_some(),
        remaining_fraction: remaining
            .zip(limit)
            .map(|(remaining, limit)| remaining as f64 / limit as f64),
        reset_after_seconds: status
            .reset_at
            .filter(|reset_at| *reset_at > now)
            .map(|reset_at| reset_at.signed_duration_since(now).num_seconds()),
    }
}

fn wilson_lower_bound(successes: u64, attempts: u64) -> f64 {
    if attempts == 0 {
        return 0.0;
    }
    let z = 1.96;
    let z_squared = z * z;
    let count = attempts as f64;
    let rate = successes as f64 / count;
    let denominator = 1.0 + z_squared / count;
    let center = rate + z_squared / (2.0 * count);
    let margin = z * (rate * (1.0 - rate) / count + z_squared / (4.0 * count * count)).sqrt();
    ((center - margin) / denominator).max(0.0)
}

pub fn hash_client_api_key(secret: &str) -> String {
    format!("{:x}", Sha256::digest(secret.as_bytes()))
}

fn constant_time_equal(left: &str, right: &str) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.bytes()
        .zip(right.bytes())
        .fold(0_u8, |difference, (left, right)| {
            difference | (left ^ right)
        })
        == 0
}

fn cooldown_backoff(failures: u32) -> Duration {
    let exponent = failures.saturating_sub(1).min(8);
    Duration::from_secs((2_u64 << exponent).min(300))
}

fn ceil_seconds(duration: Duration) -> u64 {
    duration.as_secs() + u64::from(duration.subsec_nanos() > 0)
}

fn persist(path: &PathBuf, config: &AppConfig) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp_path = path.with_extension("json.tmp");
    let bytes = serde_json::to_vec_pretty(config)?;
    #[cfg(unix)]
    let mut file = {
        use std::os::unix::fs::OpenOptionsExt;
        OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&temp_path)?
    };
    #[cfg(not(unix))]
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&temp_path)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&temp_path, fs::Permissions::from_mode(0o600))?;
    }
    fs::rename(temp_path, path)?;
    Ok(())
}

pub fn now_iso() -> String {
    Utc::now().to_rfc3339()
}

#[derive(Clone, Copy, Debug, Default)]
struct UsageTotals {
    requests: u64,
    succeeded: u64,
    failed: u64,
    input_tokens: u64,
    output_tokens: u64,
    cached_input_tokens: u64,
    cached_input_reported_events: u64,
    cache_creation_input_tokens: u64,
    cache_creation_input_reported_events: u64,
    reasoning_output_tokens: u64,
    reasoning_output_reported_events: u64,
}

type QuotaSnapshotMaps = (
    HashMap<String, QuotaStatus>,
    HashMap<(String, String), QuotaStatus>,
);

fn load_quota_snapshots(connection: &Connection) -> anyhow::Result<QuotaSnapshotMaps> {
    let mut statement = connection
        .prepare("SELECT scope, provider_id, account_id, snapshot_json FROM quota_snapshots")?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
        ))
    })?;
    let mut providers = HashMap::new();
    let mut accounts = HashMap::new();
    let mut skipped = 0;

    for row in rows {
        let (scope, provider_id, account_id, snapshot_json) = row?;
        if provider_id.is_empty()
            || (scope == QUOTA_PROVIDER_SCOPE && !account_id.is_empty())
            || (scope == QUOTA_ACCOUNT_SCOPE && account_id.is_empty())
        {
            skipped += 1;
            continue;
        }
        let stored = match serde_json::from_str::<StoredQuotaStatus>(&snapshot_json) {
            Ok(stored) => stored,
            Err(_) => {
                skipped += 1;
                continue;
            }
        };
        let Some(status) = stored.into_status() else {
            skipped += 1;
            continue;
        };
        match scope.as_str() {
            QUOTA_PROVIDER_SCOPE => {
                providers.insert(provider_id, status);
            }
            QUOTA_ACCOUNT_SCOPE => {
                accounts.insert((provider_id, account_id), status);
            }
            _ => skipped += 1,
        }
    }

    if skipped > 0 {
        tracing::warn!(
            skipped,
            "ignored malformed or invalid persisted quota snapshots"
        );
    }
    Ok((providers, accounts))
}

fn upsert_quota_snapshot(
    connection: &Connection,
    scope: &str,
    provider_id: &str,
    account_id: &str,
    status: &QuotaStatus,
) -> anyhow::Result<()> {
    let snapshot_json = serde_json::to_string(&StoredQuotaStatus::from_status(status))?;
    connection.execute(
        "INSERT INTO quota_snapshots (scope, provider_id, account_id, snapshot_json)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(scope, provider_id, account_id)
         DO UPDATE SET snapshot_json = excluded.snapshot_json",
        params![scope, provider_id, account_id, snapshot_json],
    )?;
    Ok(())
}

fn delete_quota_snapshots_for_provider(
    connection: &Connection,
    provider_id: &str,
) -> anyhow::Result<()> {
    connection.execute(
        "DELETE FROM quota_snapshots WHERE provider_id = ?1",
        [provider_id],
    )?;
    Ok(())
}

fn delete_account_quota_snapshot(
    connection: &Connection,
    provider_id: &str,
    account_id: &str,
) -> anyhow::Result<()> {
    connection.execute(
        "DELETE FROM quota_snapshots WHERE scope = ?1 AND provider_id = ?2 AND account_id = ?3",
        params![QUOTA_ACCOUNT_SCOPE, provider_id, account_id],
    )?;
    Ok(())
}

fn open_usage_db(path: &std::path::Path) -> anyhow::Result<Connection> {
    let in_memory = path == std::path::Path::new(":memory:");
    if !in_memory
        && let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    #[cfg(unix)]
    if !in_memory {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .mode(0o600)
            .open(path)?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    let connection = if in_memory {
        Connection::open_in_memory()?
    } else {
        Connection::open(path)?
    };
    connection.busy_timeout(Duration::from_secs(5))?;
    if let Some(backup) = crate::db_backup::backup_if_schema_migration_pending(&connection, path)? {
        tracing::info!(backup = %backup.display(), "created SQLite backup before schema migration");
    }
    connection.execute_batch(
        "PRAGMA journal_mode=DELETE;
         PRAGMA synchronous=NORMAL;
         CREATE TABLE IF NOT EXISTS usage_events (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             request_id TEXT NOT NULL,
             attempt_index INTEGER NOT NULL DEFAULT 1,
             at TEXT NOT NULL,
             model TEXT NOT NULL,
             provider TEXT NOT NULL,
             provider_id TEXT NOT NULL DEFAULT '',
             account_name TEXT NOT NULL DEFAULT '',
             upstream_model TEXT NOT NULL DEFAULT '',
             outcome TEXT NOT NULL,
             http_status INTEGER,
             failure_kind TEXT,
             input_tokens INTEGER NOT NULL DEFAULT 0,
             output_tokens INTEGER NOT NULL DEFAULT 0,
             input_tokens_reported INTEGER NOT NULL DEFAULT 0,
             output_tokens_reported INTEGER NOT NULL DEFAULT 0,
             cached_input_tokens INTEGER,
             cache_creation_input_tokens INTEGER,
             reasoning_output_tokens INTEGER,
             duration_ms INTEGER NOT NULL DEFAULT 0
         );
         CREATE INDEX IF NOT EXISTS usage_events_request_id_idx ON usage_events(request_id);
         CREATE INDEX IF NOT EXISTS usage_events_at_idx ON usage_events(at);
         CREATE INDEX IF NOT EXISTS usage_events_model_idx ON usage_events(model);
         CREATE INDEX IF NOT EXISTS usage_events_provider_idx ON usage_events(provider);
         CREATE TABLE IF NOT EXISTS model_prices (
             model TEXT PRIMARY KEY,
             input_usd_per_million REAL NOT NULL CHECK(input_usd_per_million >= 0),
             output_usd_per_million REAL NOT NULL CHECK(output_usd_per_million >= 0)
         );
         CREATE TABLE IF NOT EXISTS quota_snapshots (
             scope TEXT NOT NULL CHECK(scope IN ('provider', 'account')),
             provider_id TEXT NOT NULL,
             account_id TEXT NOT NULL DEFAULT '',
             snapshot_json TEXT NOT NULL,
             PRIMARY KEY(scope, provider_id, account_id)
         ) WITHOUT ROWID;",
    )?;
    let columns = {
        let mut statement = connection.prepare("PRAGMA table_info(usage_events)")?;
        statement
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut attempt_index_added = false;
    for (column, declaration) in [
        ("attempt_index", "INTEGER NOT NULL DEFAULT 1"),
        ("provider_id", "TEXT NOT NULL DEFAULT ''"),
        ("account_name", "TEXT NOT NULL DEFAULT ''"),
        ("upstream_model", "TEXT NOT NULL DEFAULT ''"),
        ("failure_kind", "TEXT"),
        ("input_tokens_reported", "INTEGER NOT NULL DEFAULT 0"),
        ("output_tokens_reported", "INTEGER NOT NULL DEFAULT 0"),
        ("cached_input_tokens", "INTEGER"),
        ("cache_creation_input_tokens", "INTEGER"),
        ("reasoning_output_tokens", "INTEGER"),
    ] {
        if !columns.iter().any(|existing| existing == column) {
            connection.execute_batch(&format!(
                "ALTER TABLE usage_events ADD COLUMN {column} {declaration}"
            ))?;
            attempt_index_added |= column == "attempt_index";
        }
    }
    if attempt_index_added {
        connection.execute(
            "UPDATE usage_events AS current SET attempt_index = (
                 SELECT COUNT(*) FROM usage_events AS earlier
                 WHERE earlier.request_id = current.request_id AND earlier.id <= current.id
             )",
            [],
        )?;
    }
    Ok(connection)
}

fn insert_usage_event(connection: &Connection, event: &UsageEvent) -> rusqlite::Result<()> {
    connection.execute(
        "INSERT INTO usage_events
         (request_id, attempt_index, at, model, provider, provider_id, account_name, upstream_model,
          outcome, http_status, failure_kind, input_tokens, output_tokens,
          input_tokens_reported, output_tokens_reported, cached_input_tokens,
          cache_creation_input_tokens, reasoning_output_tokens, duration_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                 ?17, ?18, ?19)",
        params![
            event.request_id,
            i64::from(event.attempt_index),
            event.at,
            event.model,
            event.provider,
            event.provider_id,
            event.account_name,
            event.upstream_model,
            event.outcome,
            event.http_status.map(i64::from),
            event.failure_kind,
            to_db_integer(event.input_tokens),
            to_db_integer(event.output_tokens),
            event.input_tokens_reported,
            event.output_tokens_reported,
            event.cached_input_tokens.map(to_db_integer),
            event.cache_creation_input_tokens.map(to_db_integer),
            event.reasoning_output_tokens.map(to_db_integer),
            to_db_integer(event.duration_ms),
        ],
    )?;
    Ok(())
}

fn update_usage_tokens(
    connection: &Connection,
    request_id: &str,
    provider: &str,
    usage: TokenUsage,
) -> rusqlite::Result<usize> {
    connection.execute(
        "UPDATE usage_events SET input_tokens = ?1, output_tokens = ?2,
             input_tokens_reported = ?3, output_tokens_reported = ?4,
             cached_input_tokens = ?5, cache_creation_input_tokens = ?6,
             reasoning_output_tokens = ?7
         WHERE id = (
             SELECT id FROM usage_events
             WHERE request_id = ?8 AND provider = ?9 AND outcome = 'success'
             ORDER BY id DESC LIMIT 1
         )",
        params![
            to_db_integer(usage.input_tokens),
            to_db_integer(usage.output_tokens),
            usage.input_tokens_reported,
            usage.output_tokens_reported,
            usage.cached_input_tokens.map(to_db_integer),
            usage.cache_creation_input_tokens.map(to_db_integer),
            usage.reasoning_output_tokens.map(to_db_integer),
            request_id,
            provider,
        ],
    )
}

fn update_usage_stream_failure(
    connection: &Connection,
    request_id: &str,
    provider: &str,
    duration_ms: u64,
) -> rusqlite::Result<usize> {
    connection.execute(
        "UPDATE usage_events SET outcome = 'failure', failure_kind = 'stream_error',
             duration_ms = MAX(duration_ms, ?1)
         WHERE id = (
             SELECT id FROM usage_events
             WHERE request_id = ?2 AND provider = ?3 AND outcome = 'success'
             ORDER BY id DESC LIMIT 1
         )",
        params![to_db_integer(duration_ms), request_id, provider],
    )
}

fn to_db_integer(value: u64) -> i64 {
    value.min(i64::MAX as u64) as i64
}

fn from_db_integer(value: i64) -> u64 {
    value.max(0) as u64
}

fn query_totals(connection: &Connection, cutoff: Option<&str>) -> rusqlite::Result<UsageTotals> {
    let row = connection.query_row(
        "SELECT COUNT(*),
                COALESCE(SUM(CASE WHEN outcome = 'success' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN outcome = 'failure' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(input_tokens), 0),
                COALESCE(SUM(output_tokens), 0),
                COALESCE(SUM(cached_input_tokens), 0), COUNT(cached_input_tokens),
                COALESCE(SUM(cache_creation_input_tokens), 0), COUNT(cache_creation_input_tokens),
                COALESCE(SUM(reasoning_output_tokens), 0), COUNT(reasoning_output_tokens)
         FROM usage_events WHERE (?1 IS NULL OR at >= ?1)",
        params![cutoff],
        |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, i64>(6)?,
                row.get::<_, i64>(7)?,
                row.get::<_, i64>(8)?,
                row.get::<_, i64>(9)?,
                row.get::<_, i64>(10)?,
            ))
        },
    )?;
    Ok(UsageTotals {
        requests: from_db_integer(row.0),
        succeeded: from_db_integer(row.1),
        failed: from_db_integer(row.2),
        input_tokens: from_db_integer(row.3),
        output_tokens: from_db_integer(row.4),
        cached_input_tokens: from_db_integer(row.5),
        cached_input_reported_events: from_db_integer(row.6),
        cache_creation_input_tokens: from_db_integer(row.7),
        cache_creation_input_reported_events: from_db_integer(row.8),
        reasoning_output_tokens: from_db_integer(row.9),
        reasoning_output_reported_events: from_db_integer(row.10),
    })
}

fn cost_value(requests: u64, unavailable: u64, cost: f64) -> Value {
    if requests > 0 && unavailable == 0 && cost.is_finite() {
        json!(cost)
    } else {
        Value::Null
    }
}

fn query_cost(connection: &Connection, cutoff: Option<&str>) -> rusqlite::Result<Value> {
    let (requests, cost, unavailable) = connection.query_row(
        "SELECT COUNT(*),
                COALESCE(SUM(CASE WHEN ue.input_tokens_reported = 1
                                       AND ue.output_tokens_reported = 1
                                       AND mp.model IS NOT NULL
                                  THEN (CAST(ue.input_tokens AS REAL) * mp.input_usd_per_million
                                      + CAST(ue.output_tokens AS REAL) * mp.output_usd_per_million) / 1000000.0
                                  ELSE 0.0 END), 0.0),
                COALESCE(SUM(CASE WHEN ue.input_tokens_reported = 1
                                       AND ue.output_tokens_reported = 1
                                       AND mp.model IS NOT NULL
                                  THEN 0 ELSE 1 END), 0)
         FROM usage_events ue LEFT JOIN model_prices mp ON mp.model = ue.model
         WHERE (?1 IS NULL OR ue.at >= ?1)",
        params![cutoff],
        |row| {
            Ok((
                from_db_integer(row.get(0)?),
                row.get::<_, f64>(1)?,
                from_db_integer(row.get(2)?),
            ))
        },
    )?;
    Ok(cost_value(requests, unavailable, cost))
}

fn query_breakdown(
    connection: &Connection,
    column: &str,
    cutoff: Option<&str>,
) -> rusqlite::Result<Vec<Value>> {
    let sql = format!(
        "SELECT ue.{column}, COUNT(*),
                COALESCE(SUM(CASE WHEN ue.outcome = 'success' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN ue.outcome = 'failure' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(ue.input_tokens), 0),
                COALESCE(SUM(ue.output_tokens), 0),
                COALESCE(SUM(ue.cached_input_tokens), 0), COUNT(ue.cached_input_tokens),
                COALESCE(SUM(ue.cache_creation_input_tokens), 0), COUNT(ue.cache_creation_input_tokens),
                COALESCE(SUM(ue.reasoning_output_tokens), 0), COUNT(ue.reasoning_output_tokens),
                COALESCE(SUM(CASE WHEN ue.input_tokens_reported = 1
                                       AND ue.output_tokens_reported = 1
                                       AND mp.model IS NOT NULL
                                  THEN (CAST(ue.input_tokens AS REAL) * mp.input_usd_per_million
                                      + CAST(ue.output_tokens AS REAL) * mp.output_usd_per_million) / 1000000.0
                                  ELSE 0.0 END), 0.0),
                COALESCE(SUM(CASE WHEN ue.input_tokens_reported = 1
                                       AND ue.output_tokens_reported = 1
                                       AND mp.model IS NOT NULL
                                  THEN 0 ELSE 1 END), 0)
         FROM usage_events ue LEFT JOIN model_prices mp ON mp.model = ue.model
         WHERE (?1 IS NULL OR ue.at >= ?1)
         GROUP BY ue.{column} ORDER BY COUNT(*) DESC, ue.{column} ASC LIMIT 100"
    );
    let mut statement = connection.prepare(&sql)?;
    statement
        .query_map(params![cutoff], |row| {
            let requests = from_db_integer(row.get(1)?);
            let cost = row.get::<_, f64>(12)?;
            let unavailable = from_db_integer(row.get(13)?);
            Ok(json!({
                (column): row.get::<_, String>(0)?,
                "requests": requests,
                "succeeded": from_db_integer(row.get(2)?),
                "failed": from_db_integer(row.get(3)?),
                "input_tokens": from_db_integer(row.get(4)?),
                "output_tokens": from_db_integer(row.get(5)?),
                "cached_input_tokens": from_db_integer(row.get(6)?),
                "cached_input_reported_events": from_db_integer(row.get(7)?),
                "cache_creation_input_tokens": from_db_integer(row.get(8)?),
                "cache_creation_input_reported_events": from_db_integer(row.get(9)?),
                "reasoning_output_tokens": from_db_integer(row.get(10)?),
                "reasoning_output_reported_events": from_db_integer(row.get(11)?),
                "estimated_cost_usd": cost_value(requests, unavailable, cost),
            }))
        })?
        .collect()
}

fn query_daily(connection: &Connection, cutoff: Option<&str>) -> rusqlite::Result<Vec<Value>> {
    let mut statement = connection.prepare(
        "SELECT date(ue.at), COUNT(*), COALESCE(SUM(ue.input_tokens), 0),
                COALESCE(SUM(ue.output_tokens), 0),
                COALESCE(SUM(ue.cached_input_tokens), 0), COUNT(ue.cached_input_tokens),
                COALESCE(SUM(ue.cache_creation_input_tokens), 0), COUNT(ue.cache_creation_input_tokens),
                COALESCE(SUM(ue.reasoning_output_tokens), 0), COUNT(ue.reasoning_output_tokens),
                COALESCE(SUM(CASE WHEN ue.input_tokens_reported = 1
                                       AND ue.output_tokens_reported = 1
                                       AND mp.model IS NOT NULL
                                  THEN (CAST(ue.input_tokens AS REAL) * mp.input_usd_per_million
                                      + CAST(ue.output_tokens AS REAL) * mp.output_usd_per_million) / 1000000.0
                                  ELSE 0.0 END), 0.0),
                COALESCE(SUM(CASE WHEN ue.input_tokens_reported = 1
                                       AND ue.output_tokens_reported = 1
                                       AND mp.model IS NOT NULL
                                  THEN 0 ELSE 1 END), 0)
         FROM usage_events ue LEFT JOIN model_prices mp ON mp.model = ue.model
         WHERE (?1 IS NULL OR ue.at >= ?1)
         GROUP BY date(ue.at) ORDER BY date(ue.at) ASC",
    )?;
    statement
        .query_map(params![cutoff], |row| {
            let requests = from_db_integer(row.get(1)?);
            Ok(json!({
                "date": row.get::<_, String>(0)?,
                "requests": requests,
                "input_tokens": from_db_integer(row.get(2)?),
                "output_tokens": from_db_integer(row.get(3)?),
                "cached_input_tokens": from_db_integer(row.get(4)?),
                "cached_input_reported_events": from_db_integer(row.get(5)?),
                "cache_creation_input_tokens": from_db_integer(row.get(6)?),
                "cache_creation_input_reported_events": from_db_integer(row.get(7)?),
                "reasoning_output_tokens": from_db_integer(row.get(8)?),
                "reasoning_output_reported_events": from_db_integer(row.get(9)?),
                "estimated_cost_usd": cost_value(
                    requests,
                    from_db_integer(row.get(11)?),
                    row.get::<_, f64>(10)?,
                ),
            }))
        })?
        .collect()
}

fn query_provider_spends(
    connection: &Connection,
    cutoff: Option<&str>,
) -> rusqlite::Result<HashMap<String, ProviderSpend>> {
    let mut statement = connection.prepare(
        "SELECT ue.provider_id, COUNT(*),
                COALESCE(SUM(CASE WHEN ue.input_tokens_reported = 1
                                       AND ue.output_tokens_reported = 1
                                       AND mp.model IS NOT NULL
                                  THEN (CAST(ue.input_tokens AS REAL) * mp.input_usd_per_million
                                      + CAST(ue.output_tokens AS REAL) * mp.output_usd_per_million) / 1000000.0
                                  ELSE 0.0 END), 0.0),
                COALESCE(SUM(CASE WHEN ue.input_tokens_reported = 1
                                       AND ue.output_tokens_reported = 1
                                       AND mp.model IS NOT NULL
                                  THEN 0 ELSE 1 END), 0)
         FROM usage_events ue LEFT JOIN model_prices mp ON mp.model = ue.model
         WHERE (?1 IS NULL OR ue.at >= ?1) AND ue.provider_id <> ''
         GROUP BY ue.provider_id",
    )?;
    let rows = statement.query_map(params![cutoff], |row| {
        let requests = from_db_integer(row.get(1)?);
        let cost = row.get::<_, f64>(2)?;
        let unavailable = from_db_integer(row.get(3)?);
        Ok((
            row.get::<_, String>(0)?,
            ProviderSpend {
                requests,
                estimated_cost_usd: (unavailable == 0 && cost.is_finite()).then_some(cost),
            },
        ))
    })?;
    let mut spends = HashMap::new();
    for row in rows {
        let (provider_id, spend) = row?;
        spends.insert(provider_id, spend);
    }
    Ok(spends)
}

fn query_model_prices(connection: &Connection) -> rusqlite::Result<Vec<ModelPrice>> {
    let mut statement = connection.prepare(
        "SELECT model, input_usd_per_million, output_usd_per_million
         FROM model_prices ORDER BY model ASC",
    )?;
    statement
        .query_map([], |row| {
            Ok(ModelPrice {
                model: row.get(0)?,
                input_usd_per_million: row.get(1)?,
                output_usd_per_million: row.get(2)?,
            })
        })?
        .collect()
}

fn query_analytics(
    connection: &Connection,
    period: &str,
    cutoff: Option<&str>,
) -> anyhow::Result<Value> {
    let summary = query_totals(connection, cutoff)?;
    Ok(json!({
        "period": period,
        "summary": {
            "requests": summary.requests,
            "succeeded": summary.succeeded,
            "failed": summary.failed,
            "input_tokens": summary.input_tokens,
            "output_tokens": summary.output_tokens,
            "cached_input_tokens": summary.cached_input_tokens,
            "cached_input_reported_events": summary.cached_input_reported_events,
            "cache_creation_input_tokens": summary.cache_creation_input_tokens,
            "cache_creation_input_reported_events": summary.cache_creation_input_reported_events,
            "reasoning_output_tokens": summary.reasoning_output_tokens,
            "reasoning_output_reported_events": summary.reasoning_output_reported_events,
            "estimated_cost_usd": query_cost(connection, cutoff)?,
        },
        "by_provider": query_breakdown(connection, "provider", cutoff)?,
        "by_model": query_breakdown(connection, "model", cutoff)?,
        "daily": query_daily(connection, cutoff)?,
    }))
}

fn query_latency_groups(
    connection: &Connection,
    group_expression: &str,
    label_expression: &str,
    cutoff: Option<&str>,
) -> rusqlite::Result<Vec<Value>> {
    let sql = format!(
        "WITH filtered AS (
             SELECT {group_expression} AS group_key, {label_expression} AS group_label,
                    outcome, duration_ms
             FROM usage_events WHERE (?1 IS NULL OR at >= ?1)
         ),
         summary AS (
             SELECT group_key, MAX(group_label) AS group_label, COUNT(*) AS attempts,
                    SUM(CASE WHEN outcome = 'success' THEN 1 ELSE 0 END) AS succeeded,
                    SUM(CASE WHEN outcome != 'success' THEN 1 ELSE 0 END) AS failed,
                    SUM(CASE WHEN duration_ms > 0 THEN 1 ELSE 0 END) AS latency_samples
             FROM filtered GROUP BY group_key
         ),
         ranked AS (
             SELECT group_key, duration_ms,
                    ROW_NUMBER() OVER (PARTITION BY group_key ORDER BY duration_ms) AS sample_rank,
                    COUNT(*) OVER (PARTITION BY group_key) AS sample_count
             FROM filtered WHERE duration_ms > 0
         ),
         percentiles AS (
             SELECT group_key,
                    MAX(CASE WHEN sample_rank = ((sample_count + 1) / 2)
                             THEN duration_ms END) AS p50_ms,
                    MAX(CASE WHEN sample_rank = ((sample_count * 95 + 99) / 100)
                             THEN duration_ms END) AS p95_ms
             FROM ranked GROUP BY group_key
         )
         SELECT summary.group_label, summary.attempts, summary.succeeded,
                summary.failed, summary.latency_samples, percentiles.p50_ms, percentiles.p95_ms
         FROM summary LEFT JOIN percentiles USING (group_key)
         ORDER BY summary.attempts DESC, summary.group_label COLLATE NOCASE ASC LIMIT 100"
    );
    let mut statement = connection.prepare(&sql)?;
    statement
        .query_map(params![cutoff], |row| {
            let attempts = from_db_integer(row.get(1)?);
            let succeeded = from_db_integer(row.get(2)?);
            let failed = from_db_integer(row.get(3)?);
            let success_rate = if attempts == 0 {
                0.0
            } else {
                succeeded as f64 * 100.0 / attempts as f64
            };
            Ok(json!({
                "name": row.get::<_, String>(0)?,
                "attempts": attempts,
                "succeeded": succeeded,
                "failed": failed,
                "latency_samples": from_db_integer(row.get(4)?),
                "success_rate_percent": success_rate,
                "p50_ms": row.get::<_, Option<i64>>(5)?.map(from_db_integer),
                "p95_ms": row.get::<_, Option<i64>>(6)?.map(from_db_integer),
            }))
        })?
        .collect()
}

fn query_latency(
    connection: &Connection,
    period: &str,
    cutoff: Option<&str>,
) -> anyhow::Result<Value> {
    let mut summary = query_latency_groups(connection, "'all'", "'All upstream attempts'", cutoff)?
        .into_iter()
        .next()
        .unwrap_or_else(|| {
            json!({
                "name": "All upstream attempts",
                "attempts": 0,
                "succeeded": 0,
                "failed": 0,
                "latency_samples": 0,
                "success_rate_percent": 0.0,
                "p50_ms": null,
                "p95_ms": null,
            })
        });
    summary["name"] = json!("All upstream attempts");
    Ok(json!({
        "period": period,
        "summary": summary,
        "by_provider": query_latency_groups(
            connection,
            "CASE WHEN provider_id = '' THEN provider ELSE provider_id END",
            "provider",
            cutoff,
        )?,
        "by_model": query_latency_groups(connection, "model", "model", cutoff)?,
    }))
}

fn query_recent_events(connection: &Connection) -> rusqlite::Result<Vec<UsageEvent>> {
    let mut statement = connection.prepare(
        "SELECT request_id, at, model, provider, outcome, http_status, input_tokens, output_tokens,
                input_tokens_reported, output_tokens_reported, cached_input_tokens,
                cache_creation_input_tokens, reasoning_output_tokens, duration_ms, attempt_index,
                provider_id, account_name, upstream_model, failure_kind
         FROM usage_events
         WHERE request_id IN (
             SELECT request_id FROM usage_events GROUP BY request_id
             ORDER BY MAX(id) DESC LIMIT 200
         )
         ORDER BY id DESC",
    )?;
    statement
        .query_map([], |row| {
            let status = row.get::<_, Option<i64>>(5)?;
            Ok(UsageEvent {
                request_id: row.get(0)?,
                at: row.get(1)?,
                model: row.get(2)?,
                provider: row.get(3)?,
                outcome: row.get(4)?,
                http_status: status.map(|value| value.clamp(0, u16::MAX as i64) as u16),
                input_tokens: from_db_integer(row.get(6)?),
                output_tokens: from_db_integer(row.get(7)?),
                input_tokens_reported: row.get(8)?,
                output_tokens_reported: row.get(9)?,
                cached_input_tokens: row.get::<_, Option<i64>>(10)?.map(from_db_integer),
                cache_creation_input_tokens: row.get::<_, Option<i64>>(11)?.map(from_db_integer),
                reasoning_output_tokens: row.get::<_, Option<i64>>(12)?.map(from_db_integer),
                duration_ms: from_db_integer(row.get(13)?),
                attempt_index: row.get::<_, i64>(14)?.clamp(1, u32::MAX as i64) as u32,
                provider_id: row.get(15)?,
                account_name: row.get(16)?,
                upstream_model: row.get(17)?,
                failure_kind: row.get(18)?,
            })
        })?
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ApiFormat, ComboTarget, Tier};

    #[test]
    fn combo_round_robin_sticky_limit_two_repeats_each_start_twice() {
        let mut cursors = HashMap::new();
        let key = ("combo".to_owned(), 0);
        let starts = (0..5)
            .map(|_| next_combo_rotation_index(&mut cursors, key.clone(), 2, 2))
            .collect::<Vec<_>>();
        assert_eq!(starts, [0, 0, 1, 1, 0]);
    }

    #[test]
    fn combo_round_robin_default_sticky_limit_rotates_every_request() {
        let mut cursors = HashMap::new();
        let key = ("combo".to_owned(), 0);
        let starts = (0..4)
            .map(|_| next_combo_rotation_index(&mut cursors, key.clone(), 2, 1))
            .collect::<Vec<_>>();
        assert_eq!(starts, [0, 1, 0, 1]);
    }

    #[tokio::test]
    async fn combo_round_robin_cursor_resets_when_combo_is_edited_or_deleted() {
        let config_path = std::env::temp_dir().join(format!(
            "d-router-combo-rotation-{}.json",
            uuid::Uuid::new_v4()
        ));
        let combo = ModelCombo {
            id: "sticky-rotation".to_owned(),
            name: "sticky-rotation".to_owned(),
            strategy: ComboStrategy::RoundRobin,
            sticky_limit: 2,
            targets: vec![
                ComboTarget {
                    provider_id: "provider-a".to_owned(),
                    model_alias: "shared-model".to_owned(),
                    enabled: true,
                },
                ComboTarget {
                    provider_id: "provider-b".to_owned(),
                    model_alias: "shared-model".to_owned(),
                    enabled: true,
                },
            ],
        };
        let mut config = AppConfig {
            providers: vec![test_provider("provider-a"), test_provider("provider-b")],
            combos: vec![combo.clone()],
            ..AppConfig::default()
        };
        let state = AppState::test_with_config(config.clone(), config_path.clone());
        for _ in 0..3 {
            state.candidates_for_model("sticky-rotation").await;
        }
        assert_eq!(
            state.0.combo_rotation.lock().await[&(combo.id.clone(), 0)].index,
            1
        );

        let mut edited = combo.clone();
        edited.targets.reverse();
        assert!(state.replace_combo(edited.clone()).await.unwrap());
        assert!(state.0.combo_rotation.lock().await.is_empty());
        let after_edit = state.candidates_for_model("sticky-rotation").await;
        assert_eq!(after_edit.candidates[0].0.id, "provider-b");

        assert!(state.delete_combo(&edited.id).await.unwrap());
        assert!(state.0.combo_rotation.lock().await.is_empty());
        config.combos.clear();
        let _ = config;
        let _ = std::fs::remove_file(config_path);
    }

    #[tokio::test]
    async fn database_readiness_is_read_only_and_fails_fast_when_database_is_busy() {
        let state = AppState::test_with_config(AppConfig::default(), PathBuf::new());
        assert_eq!(state.database_readiness(), Ok(()));

        let guard = state.0.usage_db.lock().await;
        assert_eq!(state.database_readiness(), Err("storage_busy"));
        drop(guard);

        assert_eq!(state.database_readiness(), Ok(()));
    }

    #[test]
    fn doctor_read_only_probe_does_not_create_a_missing_database() {
        let path = std::env::temp_dir().join(format!(
            "d-router-doctor-readonly-{}.sqlite",
            uuid::Uuid::new_v4()
        ));
        assert_eq!(
            read_only_database_readiness(&path),
            Err("storage_unavailable")
        );
        assert!(!path.exists());
    }

    #[test]
    fn api_rate_limiter_uses_a_sliding_window_per_client_key() {
        let mut limiter = ApiRateLimiter::default();
        let start = Instant::now();
        assert_eq!(limiter.admit("client-a", 2, start), None);
        assert_eq!(
            limiter.admit("client-a", 2, start + Duration::from_secs(1)),
            None
        );
        assert_eq!(
            limiter.admit("client-a", 2, start + Duration::from_secs(2)),
            Some(58)
        );
        assert_eq!(
            limiter.admit("client-b", 1, start + Duration::from_secs(2)),
            None
        );
        assert_eq!(
            limiter.admit("client-b", 1, start + Duration::from_secs(3)),
            Some(59)
        );
        assert_eq!(
            limiter.admit("client-a", 2, start + Duration::from_secs(60)),
            None
        );
        assert_eq!(
            limiter.admit("client-a", 2, start + Duration::from_secs(61)),
            None
        );
        assert_eq!(
            limiter.admit("client-a", 2, start + Duration::from_secs(62)),
            Some(58)
        );
    }

    #[test]
    fn local_admission_gcra_scopes_limits_and_allows_configured_burst() {
        let mut limiter = LocalAdmissionLimiter::default();
        let start = Instant::now();
        let key = (
            "provider-a".to_owned(),
            "account-a".to_owned(),
            "model-a".to_owned(),
        );
        assert_eq!(limiter.admit(key.clone(), 60, 1, start), None);
        assert_eq!(limiter.admit(key.clone(), 60, 1, start), Some(1));
        assert_eq!(
            limiter.admit(
                (
                    "provider-a".to_owned(),
                    "account-a".to_owned(),
                    "model-b".to_owned()
                ),
                60,
                1,
                start,
            ),
            None
        );
        assert_eq!(
            limiter.admit(
                (
                    "provider-a".to_owned(),
                    "account-b".to_owned(),
                    "model-a".to_owned()
                ),
                60,
                1,
                start,
            ),
            None
        );
        assert_eq!(
            limiter.admit(
                (
                    "provider-b".to_owned(),
                    "account-a".to_owned(),
                    "model-a".to_owned()
                ),
                60,
                1,
                start,
            ),
            None
        );
        assert_eq!(
            limiter.admit(key, 60, 1, start + Duration::from_secs(1)),
            None
        );

        let burst_key = (
            "provider-c".to_owned(),
            "account-c".to_owned(),
            "model-c".to_owned(),
        );
        assert_eq!(limiter.admit(burst_key.clone(), 30, 2, start), None);
        assert_eq!(limiter.admit(burst_key.clone(), 30, 2, start), None);
        assert_eq!(limiter.admit(burst_key.clone(), 30, 2, start), Some(2));
        assert_eq!(
            limiter.admit(burst_key, 30, 2, start + Duration::from_secs(2)),
            None
        );
        assert_eq!(
            limiter.admit(("p".into(), "a".into(), "m".into()), 0, 1, start),
            Some(60)
        );
    }

    #[test]
    fn local_admission_preview_does_not_consume_a_token() {
        let mut limiter = LocalAdmissionLimiter::default();
        let start = Instant::now();
        let key = (
            "provider-a".to_owned(),
            "account-a".to_owned(),
            "model-a".to_owned(),
        );
        assert_eq!(limiter.preview_delay(&key, 60, 1, start), None);
        assert_eq!(limiter.admit(key.clone(), 60, 1, start), None);
        assert_eq!(limiter.preview_delay(&key, 60, 1, start), Some(1));
        assert_eq!(limiter.preview_delay(&key, 60, 1, start), Some(1));
        assert_eq!(limiter.admit(key, 60, 1, start), Some(1));
    }

    #[test]
    fn local_admission_stale_cleanup_preserves_unreplenished_burst_debt() {
        let mut limiter = LocalAdmissionLimiter::default();
        let start = Instant::now();
        let large_burst = ("provider".into(), "large-burst".into(), "model".into());
        let fully_refilled = ("provider".into(), "refilled".into(), "model".into());

        for _ in 0..20 {
            assert_eq!(limiter.admit(large_burst.clone(), 1, 20, start), None);
        }
        assert_eq!(limiter.admit(fully_refilled.clone(), 60, 1, start), None);

        let after_idle = start + Duration::from_secs(11 * 60);
        assert_eq!(limiter.admit(large_burst.clone(), 1, 20, after_idle), None);
        assert!(!limiter.buckets.contains_key(&fully_refilled));
        for _ in 0..10 {
            assert_eq!(limiter.admit(large_burst.clone(), 1, 20, after_idle), None);
        }
        assert_eq!(
            limiter.admit(large_burst.clone(), 1, 20, after_idle),
            Some(60)
        );
    }

    fn test_provider(id: &str) -> Provider {
        Provider {
            id: id.to_owned(),
            name: id.to_owned(),
            base_url: "https://provider.example/v1".to_owned(),
            format: ApiFormat::OpenAi,
            tier: Tier::Subscription,
            priority: 0,
            enabled: true,
            models: vec![ModelMapping {
                alias: "shared-model".to_owned(),
                upstream: "upstream-model".to_owned(),
                capabilities: None,
                max_output_tokens: None,
            }],
            api_key: None,
            oauth: None,
            accounts: Vec::new(),
            account_selection: AccountSelection::RoundRobin,
            auth: None,
            monthly_budget_usd: None,
        }
    }

    fn test_state() -> AppState {
        let config = AppConfig {
            providers: vec![test_provider("provider-a"), test_provider("provider-b")],
            ..AppConfig::default()
        };
        AppState(Arc::new(InnerState {
            config: RwLock::new(config),
            config_path: PathBuf::new(),
            usage_db: Mutex::new(open_usage_db(std::path::Path::new(":memory:")).unwrap()),
            rotation: Mutex::new(HashMap::new()),
            combo_rotation: Mutex::new(HashMap::new()),
            cooldowns: Mutex::new(HashMap::new()),
            account_cooldowns: Mutex::new(HashMap::new()),
            account_model_cooldowns: Mutex::new(HashMap::new()),
            quota_status: Mutex::new(HashMap::new()),
            account_quota_status: Mutex::new(HashMap::new()),
            api_rate_limiter: Mutex::new(ApiRateLimiter::default()),
            local_admission_limiter: Mutex::new(LocalAdmissionLimiter::default()),
            model_discovery_cache: Mutex::new(HashMap::new()),
            session_sticky_targets: Mutex::new(HashMap::new()),
            session_sticky_hash_key: new_session_sticky_hash_key(),
            oauth_refresh_locks: Mutex::new(HashMap::new()),
            oauth_pending: Mutex::new(HashMap::new()),
            oauth_device_pending: Mutex::new(HashMap::new()),
            metrics: Mutex::new(UsageMetrics::default()),
            api_key: None,
            admin_token: None,
            started: Instant::now(),
        }))
    }

    #[tokio::test]
    async fn overview_excludes_fusion_without_two_routable_panels_and_a_judge() {
        let mut unavailable_panel = test_provider("provider-a");
        unavailable_panel.enabled = false;
        let config = AppConfig {
            providers: vec![
                unavailable_panel,
                test_provider("provider-b"),
                test_provider("provider-c"),
            ],
            combos: vec![ModelCombo {
                id: "fusion-overview-id".to_owned(),
                name: "fusion-overview".to_owned(),
                strategy: ComboStrategy::Fusion,
                sticky_limit: 1,
                targets: vec![
                    ComboTarget {
                        provider_id: "provider-a".to_owned(),
                        model_alias: "shared-model".to_owned(),
                        enabled: true,
                    },
                    ComboTarget {
                        provider_id: "provider-b".to_owned(),
                        model_alias: "shared-model".to_owned(),
                        enabled: true,
                    },
                    ComboTarget {
                        provider_id: "provider-c".to_owned(),
                        model_alias: "shared-model".to_owned(),
                        enabled: true,
                    },
                ],
            }],
            ..AppConfig::default()
        };
        let state = AppState::test_with_config(config, PathBuf::new());
        assert_eq!(state.overview().await["model_count"], 1);
    }

    fn test_state_with_database(
        config: AppConfig,
        config_path: PathBuf,
        database_path: &Path,
    ) -> AppState {
        let usage_db = open_usage_db(database_path).unwrap();
        let (quota_status, account_quota_status) = load_quota_snapshots(&usage_db).unwrap();
        AppState(Arc::new(InnerState {
            config: RwLock::new(config),
            config_path,
            usage_db: Mutex::new(usage_db),
            rotation: Mutex::new(HashMap::new()),
            combo_rotation: Mutex::new(HashMap::new()),
            cooldowns: Mutex::new(HashMap::new()),
            account_cooldowns: Mutex::new(HashMap::new()),
            account_model_cooldowns: Mutex::new(HashMap::new()),
            quota_status: Mutex::new(quota_status),
            account_quota_status: Mutex::new(account_quota_status),
            api_rate_limiter: Mutex::new(ApiRateLimiter::default()),
            local_admission_limiter: Mutex::new(LocalAdmissionLimiter::default()),
            model_discovery_cache: Mutex::new(HashMap::new()),
            session_sticky_targets: Mutex::new(HashMap::new()),
            session_sticky_hash_key: new_session_sticky_hash_key(),
            oauth_refresh_locks: Mutex::new(HashMap::new()),
            oauth_pending: Mutex::new(HashMap::new()),
            oauth_device_pending: Mutex::new(HashMap::new()),
            metrics: Mutex::new(UsageMetrics::default()),
            api_key: None,
            admin_token: None,
            started: Instant::now(),
        }))
    }

    async fn quota_snapshot_row_count(state: &AppState) -> i64 {
        state
            .0
            .usage_db
            .lock()
            .await
            .query_row("SELECT COUNT(*) FROM quota_snapshots", [], |row| row.get(0))
            .unwrap()
    }

    #[tokio::test]
    async fn oauth_snapshot_update_preserves_other_accounts_and_rejects_stale_tokens() {
        let oauth = crate::config::OAuthConfig {
            access_token: Some("target-access-old".to_owned()),
            refresh_token: Some("target-refresh-old".to_owned()),
            ..crate::config::OAuthConfig::default()
        };
        let mut target = crate::config::CredentialAccount::legacy(None, Some(oauth.clone()));
        target.id = "target-account".to_owned();
        target.name = "Target account name".to_owned();
        let mut other_oauth = oauth.clone();
        other_oauth.access_token = Some("other-access".to_owned());
        other_oauth.refresh_token = Some("other-refresh".to_owned());
        let mut other = crate::config::CredentialAccount::legacy(None, Some(other_oauth));
        other.id = "other-account".to_owned();
        let mut provider = test_provider("provider-a");
        provider.accounts = vec![target, other];
        let config_path = std::env::temp_dir().join(format!(
            "d-router-oauth-snapshot-{}.json",
            uuid::Uuid::new_v4()
        ));
        let state = AppState::test_with_config(
            AppConfig {
                providers: vec![provider],
                ..AppConfig::default()
            },
            config_path.clone(),
        );

        let mut refreshed = oauth.clone();
        refreshed.access_token = Some("target-access-new".to_owned());
        assert!(
            state
                .update_provider_oauth_account_if_snapshot_matches(
                    "provider-a",
                    "target-account",
                    &oauth,
                    refreshed.clone(),
                )
                .await
                .unwrap()
        );
        let stored = state.find_provider("provider-a").await.unwrap();
        let accounts = stored.credential_accounts();
        let target = accounts
            .iter()
            .find(|account| account.id == "target-account")
            .unwrap();
        assert_eq!(target.name, "Target account name");
        assert_eq!(
            target.oauth.as_ref().unwrap().access_token.as_deref(),
            Some("target-access-new")
        );
        let other = accounts
            .iter()
            .find(|account| account.id == "other-account")
            .unwrap();
        assert_eq!(
            other.oauth.as_ref().unwrap().access_token.as_deref(),
            Some("other-access")
        );
        assert_eq!(
            other.oauth.as_ref().unwrap().refresh_token.as_deref(),
            Some("other-refresh")
        );

        let mut edited = state.config_snapshot().await;
        edited.providers[0].accounts[0]
            .oauth
            .as_mut()
            .unwrap()
            .access_token = Some("manually-edited-access".to_owned());
        state.save_config(edited).await.unwrap();
        let mut stale_result = refreshed.clone();
        stale_result.access_token = Some("stale-refresh-result".to_owned());
        assert!(
            !state
                .update_provider_oauth_account_if_snapshot_matches(
                    "provider-a",
                    "target-account",
                    &refreshed,
                    stale_result.clone(),
                )
                .await
                .unwrap()
        );
        let current = state.find_provider("provider-a").await.unwrap();
        assert_eq!(
            current.credential_accounts()[0]
                .oauth
                .as_ref()
                .unwrap()
                .access_token
                .as_deref(),
            Some("manually-edited-access")
        );
        let _ = std::fs::remove_file(config_path);
    }

    #[tokio::test]
    async fn model_discovery_cache_expires_and_stays_bounded() {
        let state = test_state();
        let ttl = state
            .cache_discovered_models(
                "provider-a/account-a/token-hash".to_owned(),
                vec!["model-a".to_owned()],
            )
            .await;
        assert_eq!(ttl, MODEL_DISCOVERY_CACHE_TTL.as_secs());
        let cached = state
            .cached_discovered_models("provider-a/account-a/token-hash")
            .await
            .unwrap();
        assert_eq!(cached.0, vec!["model-a"]);
        assert!(cached.1 > 0 && cached.1 <= ttl);
        assert!(
            state
                .stale_discovered_models("provider-a/account-a/token-hash")
                .await
                .is_none()
        );

        {
            let mut cache = state.0.model_discovery_cache.lock().await;
            let entry = cache.get_mut("provider-a/account-a/token-hash").unwrap();
            let now = Instant::now();
            entry.expires_at = now - Duration::from_secs(1);
            entry.stale_until = now + MODEL_DISCOVERY_CACHE_STALE_GRACE;
        }
        assert!(
            state
                .cached_discovered_models("provider-a/account-a/token-hash")
                .await
                .is_none()
        );
        let stale = state
            .stale_discovered_models("provider-a/account-a/token-hash")
            .await
            .unwrap();
        assert_eq!(stale.0, vec!["model-a"]);
        assert!(stale.1 > 0 && stale.1 <= MODEL_DISCOVERY_CACHE_STALE_GRACE.as_secs());
        state
            .0
            .model_discovery_cache
            .lock()
            .await
            .get_mut("provider-a/account-a/token-hash")
            .unwrap()
            .stale_until = Instant::now() - Duration::from_secs(1);
        assert!(
            state
                .stale_discovered_models("provider-a/account-a/token-hash")
                .await
                .is_none()
        );

        for index in 0..=MODEL_DISCOVERY_CACHE_LIMIT {
            state
                .cache_discovered_models(format!("key-{index}"), Vec::new())
                .await;
        }
        assert_eq!(
            state.0.model_discovery_cache.lock().await.len(),
            MODEL_DISCOVERY_CACHE_LIMIT
        );
    }

    fn account(id: &str, priority: i32) -> CredentialAccount {
        CredentialAccount {
            id: id.to_owned(),
            name: id.to_owned(),
            enabled: true,
            priority,
            admission_requests_per_minute: None,
            admission_burst: None,
            runtime_transport: None,
            api_key: Some(format!("secret-{id}")),
            oauth: None,
        }
    }

    fn usage_event(
        request_id: &str,
        provider_id: &str,
        model: &str,
        input_tokens: u64,
        output_tokens: u64,
        input_reported: bool,
        output_reported: bool,
    ) -> UsageEvent {
        UsageEvent {
            request_id: request_id.to_owned(),
            attempt_index: 1,
            at: Utc::now().to_rfc3339(),
            model: model.to_owned(),
            provider: provider_id.to_owned(),
            provider_id: provider_id.to_owned(),
            account_name: "test-account".to_owned(),
            upstream_model: model.to_owned(),
            outcome: "success".to_owned(),
            http_status: Some(200),
            failure_kind: None,
            input_tokens,
            output_tokens,
            input_tokens_reported: input_reported,
            output_tokens_reported: output_reported,
            cached_input_tokens: None,
            cache_creation_input_tokens: None,
            reasoning_output_tokens: None,
            duration_ms: 10,
        }
    }

    fn route_history_event(
        request_id: &str,
        model: &str,
        provider_id: &str,
        outcome: &str,
        duration_ms: u64,
        at: String,
    ) -> UsageEvent {
        UsageEvent {
            request_id: request_id.to_owned(),
            attempt_index: 1,
            at,
            model: model.to_owned(),
            provider: provider_id.to_owned(),
            provider_id: provider_id.to_owned(),
            account_name: "test-account".to_owned(),
            upstream_model: model.to_owned(),
            outcome: outcome.to_owned(),
            http_status: Some(if outcome == "success" { 200 } else { 503 }),
            failure_kind: (outcome != "success").then(|| "http_error".to_owned()),
            input_tokens: 0,
            output_tokens: 0,
            input_tokens_reported: false,
            output_tokens_reported: false,
            cached_input_tokens: None,
            cache_creation_input_tokens: None,
            reasoning_output_tokens: None,
            duration_ms,
        }
    }

    #[tokio::test]
    async fn provider_cap_spend_aggregates_all_attempts_and_falls_back_at_limit() {
        let state = test_state();
        state
            .save_model_price(ModelPrice {
                model: "shared-model".to_owned(),
                input_usd_per_million: 2.0,
                output_usd_per_million: 4.0,
            })
            .await
            .unwrap();
        state
            .record(usage_event(
                "cap-request-1",
                "provider-a",
                "shared-model",
                500_000,
                0,
                true,
                true,
            ))
            .await;
        state
            .record(usage_event(
                "cap-request-2",
                "provider-a",
                "shared-model",
                0,
                500_000,
                true,
                true,
            ))
            .await;
        state.0.config.write().await.providers[0].monthly_budget_usd = Some(2.0);

        let dashboard = state.budget_dashboard().await.unwrap();
        assert_eq!(dashboard["provider_budgets"][0]["requests"], 2);
        assert_eq!(dashboard["provider_budgets"][0]["estimated_cost_usd"], 3.0);

        state.0.config.write().await.providers[0].monthly_budget_usd = Some(3.0);
        let at_limit = state.candidates_for_model("shared-model").await;
        assert!(
            !at_limit
                .candidates
                .iter()
                .any(|(provider, _)| provider.id == "provider-a")
        );
        assert!(
            at_limit
                .candidates
                .iter()
                .any(|(provider, _)| provider.id == "provider-b")
        );
        assert_eq!(at_limit.budget_limited, 1);

        state.0.config.write().await.providers[0].monthly_budget_usd = Some(2.99);
        let over_limit = state.candidates_for_model("shared-model").await;
        assert!(
            !over_limit
                .candidates
                .iter()
                .any(|(provider, _)| provider.id == "provider-a")
        );
        assert!(
            over_limit
                .candidates
                .iter()
                .any(|(provider, _)| provider.id == "provider-b")
        );
        assert_eq!(over_limit.budget_limited, 1);

        state.0.config.write().await.providers[0].monthly_budget_usd = Some(4.0);
        let under_limit = state.candidates_for_model("shared-model").await;
        assert!(
            under_limit
                .candidates
                .iter()
                .any(|(provider, _)| provider.id == "provider-a")
        );
        assert_eq!(under_limit.budget_limited, 0);
    }

    #[tokio::test]
    async fn provider_caps_fail_closed_for_unknown_spend_but_keep_uncapped_fallbacks() {
        let state = test_state();
        {
            let mut config = state.0.config.write().await;
            config.providers[0].monthly_budget_usd = Some(10.0);
        }
        state
            .record(usage_event(
                "unknown-cap-request",
                "provider-a",
                "unpriced-model",
                100,
                10,
                true,
                false,
            ))
            .await;

        let fallback = state.candidates_for_model("shared-model").await;
        assert_eq!(fallback.candidates.len(), 1);
        assert_eq!(fallback.candidates[0].0.id, "provider-b");
        assert_eq!(fallback.budget_unknown, 1);
        assert_eq!(fallback.budget_limited, 0);

        {
            let mut config = state.0.config.write().await;
            config.providers[1].monthly_budget_usd = Some(10.0);
        }
        state
            .record(usage_event(
                "unknown-cap-request-2",
                "provider-b",
                "unpriced-model",
                100,
                10,
                true,
                false,
            ))
            .await;
        let blocked = state.candidates_for_model("shared-model").await;
        assert!(blocked.candidates.is_empty());
        assert_eq!(blocked.budget_unknown, 2);
    }

    #[tokio::test]
    async fn account_selection_rotates_or_uses_priority_and_skips_cooldowns() {
        let state = test_state();
        {
            let mut config = state.0.config.write().await;
            let provider = &mut config.providers[0];
            provider.accounts = vec![account("a", 5), account("b", -1), account("c", 2)];
        }
        let provider = state.find_provider("provider-a").await.unwrap();
        let (first, _) = state.account_candidates(&provider).await;
        let (second, _) = state.account_candidates(&provider).await;
        assert_eq!(
            first
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            ["a", "b", "c"]
        );
        assert_eq!(
            second
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            ["b", "c", "a"]
        );

        state.0.config.write().await.providers[0].account_selection = AccountSelection::Priority;
        state
            .mark_account_failure("provider-a", "b", Some(Duration::from_secs(30)))
            .await;
        let provider = state.find_provider("provider-a").await.unwrap();
        let (ordered, retry) = state.account_candidates(&provider).await;
        assert_eq!(
            ordered
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            ["c", "a"]
        );
        assert_eq!(retry, Some(30));
    }

    #[tokio::test]
    async fn model_cooldown_is_scoped_to_provider_account_and_alias() {
        let state = test_state();
        {
            let mut config = state.0.config.write().await;
            config.providers[0].accounts = vec![account("a", 0), account("b", 1)];
            config.providers[0].account_selection = AccountSelection::Priority;
            config.providers[1].accounts = vec![account("a", 0)];
        }
        state
            .mark_account_model_failure("provider-a", "a", "shared-model", Duration::from_secs(900))
            .await;

        let provider_a = state.find_provider("provider-a").await.unwrap();
        let (shared_model, _) = state
            .account_candidates_scoped(&provider_a, Some("shared-model"), None)
            .await;
        assert_eq!(
            shared_model
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            ["b"]
        );
        let (other_model, _) = state
            .account_candidates_scoped(&provider_a, Some("other-model"), None)
            .await;
        assert_eq!(
            other_model
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            ["a", "b"]
        );

        let provider_b = state.find_provider("provider-b").await.unwrap();
        let (other_provider, _) = state
            .account_candidates_scoped(&provider_b, Some("shared-model"), None)
            .await;
        assert_eq!(other_provider.len(), 1);

        state
            .mark_account_model_failure("provider-a", "a", "other-model", Duration::from_secs(900))
            .await;
        state
            .mark_account_model_success("provider-a", "a", "shared-model")
            .await;
        let (shared_after_success, _) = state
            .account_candidates_scoped(&provider_a, Some("shared-model"), None)
            .await;
        assert_eq!(shared_after_success.len(), 2);
        let (other_after_success, _) = state
            .account_candidates_scoped(&provider_a, Some("other-model"), None)
            .await;
        assert_eq!(
            other_after_success
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            ["b"]
        );
    }

    #[tokio::test]
    async fn model_quota_backoff_is_exponential_scoped_and_bounded() {
        let state = test_state();
        {
            let mut config = state.0.config.write().await;
            config.providers[0].accounts = vec![account("a", 0), account("b", 1)];
            config.providers[0].account_selection = AccountSelection::Priority;
        }
        assert_eq!(
            state
                .mark_account_model_quota_failure("provider-a", "a", "quota-model", None)
                .await,
            Duration::from_secs(2)
        );
        {
            let key = (
                "provider-a".to_owned(),
                "a".to_owned(),
                "quota-model".to_owned(),
            );
            state
                .0
                .account_model_cooldowns
                .lock()
                .await
                .get_mut(&key)
                .unwrap()
                .until = Instant::now() - Duration::from_secs(1);
        }
        assert_eq!(
            state
                .mark_account_model_quota_failure("provider-a", "a", "quota-model", None)
                .await,
            Duration::from_secs(4)
        );
        assert_eq!(
            state
                .mark_account_model_quota_failure(
                    "provider-a",
                    "a",
                    "other-model",
                    Some(Duration::from_secs(900)),
                )
                .await,
            ACCOUNT_MODEL_BACKOFF_MAX
        );
        assert_eq!(
            state
                .mark_account_model_quota_reset(
                    "provider-a",
                    "a",
                    "reset-model",
                    Duration::from_secs(3600),
                )
                .await,
            ACCOUNT_MODEL_PROVIDER_RESET_MAX
        );
        let provider = state.find_provider("provider-a").await.unwrap();
        let (quota_model, _) = state
            .account_candidates_scoped(&provider, Some("quota-model"), None)
            .await;
        assert_eq!(
            quota_model
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            ["b"]
        );
        let (unaffected_model, _) = state
            .account_candidates_scoped(&provider, Some("healthy-model"), None)
            .await;
        assert_eq!(
            unaffected_model
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            ["a", "b"]
        );
        state
            .mark_account_model_success("provider-a", "a", "quota-model")
            .await;
        let (recovered_model, _) = state
            .account_candidates_scoped(&provider, Some("quota-model"), None)
            .await;
        assert_eq!(recovered_model.len(), 2);
    }

    #[tokio::test]
    async fn model_cooldown_expiry_is_pruned_and_duration_is_capped() {
        let state = test_state();
        state
            .mark_account_model_failure("provider-a", "a", "long-model", Duration::from_secs(3600))
            .await;
        let remaining = state
            .account_model_cooldown_remaining_seconds("provider-a", "a", "long-model")
            .await
            .unwrap();
        assert!(remaining <= ACCOUNT_MODEL_COOLDOWN_MAX.as_secs());
        {
            let key = (
                "provider-a".to_owned(),
                "a".to_owned(),
                "long-model".to_owned(),
            );
            let mut locks = state.0.account_model_cooldowns.lock().await;
            let cooldown = locks.get_mut(&key).unwrap();
            cooldown.until = Instant::now() - Duration::from_secs(1);
            cooldown.last_failure =
                Instant::now() - ACCOUNT_MODEL_BACKOFF_RETENTION - Duration::from_secs(1);
        }
        assert_eq!(
            state
                .account_model_cooldown_remaining_seconds("provider-a", "a", "long-model")
                .await,
            None
        );
        assert!(state.0.account_model_cooldowns.lock().await.is_empty());
    }

    #[tokio::test]
    async fn model_cooldown_map_evicts_earliest_entry_at_capacity() {
        let state = test_state();
        let now = Instant::now();
        {
            let mut locks = state.0.account_model_cooldowns.lock().await;
            for index in 0..ACCOUNT_MODEL_COOLDOWN_LIMIT {
                let expiry = now + Duration::from_secs(if index == 0 { 60 } else { 120 });
                locks.insert(
                    (
                        "provider-a".to_owned(),
                        "account-a".to_owned(),
                        format!("model-{index}"),
                    ),
                    AccountModelCooldown {
                        failures: 0,
                        until: expiry,
                        last_failure: now,
                    },
                );
            }
        }
        state
            .mark_account_model_failure(
                "provider-a",
                "account-a",
                "new-model",
                Duration::from_secs(30),
            )
            .await;
        let locks = state.0.account_model_cooldowns.lock().await;
        assert_eq!(locks.len(), ACCOUNT_MODEL_COOLDOWN_LIMIT);
        assert!(!locks.contains_key(&(
            "provider-a".to_owned(),
            "account-a".to_owned(),
            "model-0".to_owned(),
        )));
        assert!(locks.contains_key(&(
            "provider-a".to_owned(),
            "account-a".to_owned(),
            "new-model".to_owned(),
        )));
    }

    #[tokio::test]
    async fn account_routing_skips_only_exhausted_credentials_and_keeps_unknown_or_positive() {
        let state = test_state();
        {
            let mut config = state.0.config.write().await;
            config.providers[0].accounts = vec![
                account("exhausted", 0),
                account("positive", 1),
                account("unknown", 2),
            ];
            config.providers[0].account_selection = AccountSelection::Priority;
        }
        let mut exhausted_headers = reqwest::header::HeaderMap::new();
        exhausted_headers.insert(
            "ratelimit-remaining",
            reqwest::header::HeaderValue::from_static("0"),
        );
        exhausted_headers.insert(
            "ratelimit-reset",
            reqwest::header::HeaderValue::from_static("60"),
        );
        state
            .observe_account_quota("provider-a", "exhausted", &exhausted_headers)
            .await;
        let mut positive_headers = reqwest::header::HeaderMap::new();
        positive_headers.insert(
            "ratelimit-remaining",
            reqwest::header::HeaderValue::from_static("8"),
        );
        state
            .observe_account_quota("provider-a", "positive", &positive_headers)
            .await;

        let provider = state.find_provider("provider-a").await.unwrap();
        let (eligible, retry) = state.account_candidates(&provider).await;
        assert_eq!(
            eligible
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            ["positive", "unknown"]
        );
        assert_eq!(retry, Some(60));
    }

    #[tokio::test]
    async fn all_exhausted_accounts_report_the_earliest_quota_retry() {
        let state = test_state();
        {
            let mut config = state.0.config.write().await;
            config.providers[0].accounts = vec![account("later", 0), account("sooner", 1)];
            config.providers[0].account_selection = AccountSelection::Priority;
        }
        for (account_id, reset) in [("later", "40"), ("sooner", "15")] {
            let mut headers = reqwest::header::HeaderMap::new();
            headers.insert(
                "ratelimit-remaining",
                reqwest::header::HeaderValue::from_static("0"),
            );
            headers.insert(
                "ratelimit-reset",
                reqwest::header::HeaderValue::from_str(reset).unwrap(),
            );
            state
                .observe_account_quota("provider-a", account_id, &headers)
                .await;
        }

        let provider = state.find_provider("provider-a").await.unwrap();
        let (eligible, retry) = state.account_candidates(&provider).await;
        assert!(eligible.is_empty());
        assert_eq!(retry, Some(15));
    }

    #[tokio::test]
    async fn provider_quota_snapshot_does_not_suppress_other_credential_accounts() {
        let state = test_state();
        {
            let mut config = state.0.config.write().await;
            config.providers[0].accounts = vec![account("one", 0), account("two", 1)];
            config.providers[0].account_selection = AccountSelection::Priority;
        }
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            "ratelimit-remaining",
            reqwest::header::HeaderValue::from_static("0"),
        );
        state.observe_provider_quota("provider-a", &headers).await;

        let provider = state.find_provider("provider-a").await.unwrap();
        let (eligible, retry) = state.account_candidates(&provider).await;
        assert_eq!(eligible.len(), 2);
        assert!(retry.is_none());
    }

    #[tokio::test]
    async fn cooldown_skips_provider_and_success_resets_it() {
        let state = test_state();
        state.mark_provider_failure("provider-a", None).await;

        let route = state.candidates_for_model("shared-model").await;
        assert!(route.configured);
        assert_eq!(route.candidates.len(), 1);
        assert_eq!(route.candidates[0].0.id, "provider-b");
        assert!(route.retry_after_seconds.is_none());
        assert_eq!(
            state
                .provider_runtime_status("provider-a")
                .await
                .consecutive_failures,
            1
        );

        state.mark_provider_success("provider-a").await;
        assert_eq!(
            state
                .candidates_for_model("shared-model")
                .await
                .candidates
                .len(),
            2
        );
    }

    #[tokio::test]
    async fn request_capabilities_skip_known_mismatches_and_keep_unknown_as_fallback() {
        let state = test_state();
        {
            let mut config = state.0.config.write().await;
            config.providers[0].models[0].capabilities = Some(vec![ModelCapability::Images]);
            config.providers[1].models[0].capabilities = Some(vec![ModelCapability::Tools]);
            config.providers.push(test_provider("provider-unknown"));
            config.combos.push(ModelCombo {
                id: "capability-combo-id".to_owned(),
                sticky_limit: 1,
                name: "capability-combo".to_owned(),
                strategy: ComboStrategy::Sequential,
                targets: vec![
                    ComboTarget {
                        provider_id: "provider-a".to_owned(),
                        model_alias: "shared-model".to_owned(),
                        enabled: true,
                    },
                    ComboTarget {
                        provider_id: "provider-unknown".to_owned(),
                        model_alias: "shared-model".to_owned(),
                        enabled: true,
                    },
                    ComboTarget {
                        provider_id: "provider-b".to_owned(),
                        model_alias: "shared-model".to_owned(),
                        enabled: true,
                    },
                ],
            });
        }

        let tool_route = state
            .candidates_for_request("capability-combo", &[ModelCapability::Tools])
            .await;
        assert_eq!(tool_route.capability_excluded, 1);
        assert_eq!(
            tool_route
                .candidates
                .iter()
                .map(|(provider, _)| provider.id.as_str())
                .collect::<Vec<_>>(),
            ["provider-b", "provider-unknown"]
        );

        let image_route = state
            .candidates_for_request("capability-combo", &[ModelCapability::Images])
            .await;
        assert_eq!(image_route.capability_excluded, 1);
        assert_eq!(
            image_route
                .candidates
                .iter()
                .map(|(provider, _)| provider.id.as_str())
                .collect::<Vec<_>>(),
            ["provider-a", "provider-unknown"]
        );

        let ordinary_route = state.candidates_for_model("capability-combo").await;
        assert_eq!(ordinary_route.capability_excluded, 0);
        assert_eq!(
            ordinary_route
                .candidates
                .iter()
                .map(|(provider, _)| provider.id.as_str())
                .collect::<Vec<_>>(),
            ["provider-a", "provider-unknown", "provider-b"]
        );
    }

    #[tokio::test]
    async fn output_capacity_skips_only_known_too_small_mappings_and_handles_large_budgets() {
        let state = test_state();
        {
            let mut config = state.0.config.write().await;
            config.providers[0].models[0].max_output_tokens = Some(64);
        }

        let fits = state
            .candidates_for_request_with_output("shared-model", &[], Some(64))
            .await;
        assert_eq!(fits.capacity_excluded, 0);
        assert_eq!(
            fits.candidates
                .iter()
                .map(|(provider, _)| provider.id.as_str())
                .collect::<Vec<_>>(),
            ["provider-a", "provider-b"]
        );

        let unknown_fallback = state
            .candidates_for_request_with_output("shared-model", &[], Some(65))
            .await;
        assert_eq!(unknown_fallback.capacity_excluded, 1);
        assert_eq!(unknown_fallback.candidates.len(), 1);
        assert_eq!(unknown_fallback.candidates[0].0.id, "provider-b");

        let huge_budget = state
            .candidates_for_request_with_output("shared-model", &[], Some(u64::MAX))
            .await;
        assert_eq!(huge_budget.capacity_excluded, 1);
        assert_eq!(huge_budget.candidates.len(), 1);
        assert_eq!(huge_budget.candidates[0].0.id, "provider-b");

        {
            let mut config = state.0.config.write().await;
            config.providers[1].models[0].max_output_tokens = Some(32);
        }
        let all_too_small = state
            .candidates_for_request_with_output("shared-model", &[], Some(u64::MAX))
            .await;
        assert!(all_too_small.candidates.is_empty());
        assert_eq!(all_too_small.capacity_excluded, 2);
    }

    #[tokio::test]
    async fn capacity_filter_preserves_explicit_combo_order() {
        let state = test_state();
        {
            let mut config = state.0.config.write().await;
            config.providers[0].models[0].max_output_tokens = Some(128);
            config.providers[1].models[0].max_output_tokens = Some(64);
            config.combos.push(ModelCombo {
                id: "capacity-combo-id".to_owned(),
                sticky_limit: 1,
                name: "capacity-combo".to_owned(),
                strategy: ComboStrategy::Sequential,
                targets: vec![
                    ComboTarget {
                        provider_id: "provider-b".to_owned(),
                        model_alias: "shared-model".to_owned(),
                        enabled: true,
                    },
                    ComboTarget {
                        provider_id: "provider-a".to_owned(),
                        model_alias: "shared-model".to_owned(),
                        enabled: true,
                    },
                ],
            });
        }

        let fits = state
            .candidates_for_request_with_output("capacity-combo", &[], Some(64))
            .await;
        assert_eq!(
            fits.candidates
                .iter()
                .map(|(provider, _)| provider.id.as_str())
                .collect::<Vec<_>>(),
            ["provider-b", "provider-a"]
        );

        let skips_first = state
            .candidates_for_request_with_output("capacity-combo", &[], Some(65))
            .await;
        assert_eq!(skips_first.capacity_excluded, 1);
        assert_eq!(skips_first.candidates.len(), 1);
        assert_eq!(skips_first.candidates[0].0.id, "provider-a");
    }

    #[tokio::test]
    async fn combo_candidates_keep_explicit_order_and_skip_cooling_targets() {
        let state = test_state();
        state.0.config.write().await.combos.push(ModelCombo {
            id: "combo-1".to_owned(),
            sticky_limit: 1,
            name: "ordered-combo".to_owned(),
            strategy: ComboStrategy::Sequential,
            targets: vec![
                ComboTarget {
                    provider_id: "provider-b".to_owned(),
                    model_alias: "shared-model".to_owned(),
                    enabled: true,
                },
                ComboTarget {
                    provider_id: "provider-a".to_owned(),
                    model_alias: "shared-model".to_owned(),
                    enabled: true,
                },
            ],
        });

        let ordered = state.candidates_for_model("ordered-combo").await;
        assert!(ordered.is_combo);
        assert_eq!(
            ordered
                .candidates
                .iter()
                .map(|(provider, _)| provider.id.as_str())
                .collect::<Vec<_>>(),
            ["provider-b", "provider-a"]
        );

        state.0.config.write().await.combos[0].targets[0].enabled = false;
        let paused_primary = state.candidates_for_model("ordered-combo").await;
        assert_eq!(paused_primary.candidates.len(), 1);
        assert_eq!(paused_primary.candidates[0].0.id, "provider-a");
        state.0.config.write().await.combos[0].targets[0].enabled = true;

        state.mark_provider_failure("provider-b", None).await;
        let after_cooldown = state.candidates_for_model("ordered-combo").await;
        assert_eq!(after_cooldown.candidates.len(), 1);
        assert_eq!(after_cooldown.candidates[0].0.id, "provider-a");
    }

    #[tokio::test]
    async fn session_sticky_prefers_last_success_and_isolates_clients_and_sessions() {
        let state = test_state();
        state.0.config.write().await.combos.push(ModelCombo {
            id: "sticky-combo-id".to_owned(),
            sticky_limit: 1,
            name: "sticky-combo".to_owned(),
            strategy: ComboStrategy::SessionSticky,
            targets: vec![
                ComboTarget {
                    provider_id: "provider-a".to_owned(),
                    model_alias: "shared-model".to_owned(),
                    enabled: true,
                },
                ComboTarget {
                    provider_id: "provider-b".to_owned(),
                    model_alias: "shared-model".to_owned(),
                    enabled: true,
                },
            ],
        });
        let client_a = ApiRequestAccess::Managed {
            key_id: "managed-a".to_owned(),
            allowed_models: Vec::new(),
            requests_per_minute: None,
            allowed_accounts: None,
            allowed_endpoints: None,
        };
        let client_b = ApiRequestAccess::Managed {
            key_id: "managed-b".to_owned(),
            allowed_models: Vec::new(),
            requests_per_minute: None,
            allowed_accounts: None,
            allowed_endpoints: None,
        };
        state
            .remember_session_sticky_target(
                Some("sticky-combo-id"),
                Some("session-1"),
                &client_a,
                "provider-b",
                "shared-model",
            )
            .await;

        let mut same_client = state.candidates_for_model("sticky-combo").await.candidates;
        state
            .prioritize_session_sticky_candidate(
                Some("sticky-combo-id"),
                Some("session-1"),
                &client_a,
                &mut same_client,
            )
            .await;
        assert_eq!(same_client[0].0.id, "provider-b");

        let mut other_session = state.candidates_for_model("sticky-combo").await.candidates;
        state
            .prioritize_session_sticky_candidate(
                Some("sticky-combo-id"),
                Some("session-2"),
                &client_a,
                &mut other_session,
            )
            .await;
        assert_eq!(other_session[0].0.id, "provider-a");

        let mut other_client = state.candidates_for_model("sticky-combo").await.candidates;
        state
            .prioritize_session_sticky_candidate(
                Some("sticky-combo-id"),
                Some("session-1"),
                &client_b,
                &mut other_client,
            )
            .await;
        assert_eq!(other_client[0].0.id, "provider-a");

        let mut no_session_identity = state.candidates_for_model("sticky-combo").await.candidates;
        state
            .prioritize_session_sticky_candidate(
                Some("sticky-combo-id"),
                None,
                &client_a,
                &mut no_session_identity,
            )
            .await;
        assert_eq!(no_session_identity[0].0.id, "provider-a");

        state
            .clear_session_sticky_target(Some("sticky-combo-id"), Some("session-1"), &client_a)
            .await;
        let mut after_failure = state.candidates_for_model("sticky-combo").await.candidates;
        state
            .prioritize_session_sticky_candidate(
                Some("sticky-combo-id"),
                Some("session-1"),
                &client_a,
                &mut after_failure,
            )
            .await;
        assert_eq!(after_failure[0].0.id, "provider-a");
    }

    #[test]
    fn session_sticky_state_expires_and_evicts_oldest_at_capacity() {
        let started = Instant::now();
        let mut targets = HashMap::new();
        let expired_key = ("combo".to_owned(), [1; 32]);
        let fresh_key = ("combo".to_owned(), [2; 32]);
        targets.insert(
            expired_key.clone(),
            SessionStickyTarget {
                provider_id: "provider-a".to_owned(),
                model_alias: "model".to_owned(),
                last_seen: started - SESSION_STICKY_TTL - Duration::from_secs(1),
            },
        );
        targets.insert(
            fresh_key.clone(),
            SessionStickyTarget {
                provider_id: "provider-b".to_owned(),
                model_alias: "model".to_owned(),
                last_seen: started,
            },
        );
        prune_session_sticky_targets(&mut targets, started);
        assert!(!targets.contains_key(&expired_key));
        assert!(targets.contains_key(&fresh_key));

        targets.clear();
        for index in 0..SESSION_STICKY_LIMIT {
            let mut digest = [0; 32];
            digest[..8].copy_from_slice(&(index as u64).to_be_bytes());
            targets.insert(
                ("combo".to_owned(), digest),
                SessionStickyTarget {
                    provider_id: "provider-a".to_owned(),
                    model_alias: "model".to_owned(),
                    last_seen: started + Duration::from_nanos(index as u64),
                },
            );
        }
        let oldest_key = ("combo".to_owned(), [0; 32]);
        let mut newest_digest = [0; 32];
        newest_digest[..8].copy_from_slice(&(SESSION_STICKY_LIMIT as u64).to_be_bytes());
        let now = started + Duration::from_secs(1);
        insert_session_sticky_target(
            &mut targets,
            ("combo".to_owned(), newest_digest),
            SessionStickyTarget {
                provider_id: "provider-b".to_owned(),
                model_alias: "model".to_owned(),
                last_seen: now,
            },
            now,
        );
        assert_eq!(targets.len(), SESSION_STICKY_LIMIT);
        assert!(!targets.contains_key(&oldest_key));
        assert!(targets.contains_key(&("combo".to_owned(), newest_digest)));
    }

    #[tokio::test]
    async fn strict_combo_never_promotes_later_targets_when_primary_is_unavailable_or_incompatible()
    {
        let state = test_state();
        state.0.config.write().await.combos.push(ModelCombo {
            id: "strict-combo-id".to_owned(),
            sticky_limit: 1,
            name: "strict-combo".to_owned(),
            strategy: ComboStrategy::Strict,
            targets: vec![
                ComboTarget {
                    provider_id: "provider-a".to_owned(),
                    model_alias: "shared-model".to_owned(),
                    enabled: true,
                },
                ComboTarget {
                    provider_id: "provider-b".to_owned(),
                    model_alias: "shared-model".to_owned(),
                    enabled: true,
                },
            ],
        });

        let primary_only = state.candidates_for_model("strict-combo").await;
        assert_eq!(primary_only.candidates.len(), 1);
        assert_eq!(primary_only.candidates[0].0.id, "provider-a");

        {
            let mut config = state.0.config.write().await;
            config
                .providers
                .iter_mut()
                .find(|provider| provider.id == "provider-a")
                .unwrap()
                .enabled = false;
        }
        let disabled = state.candidates_for_model("strict-combo").await;
        assert!(disabled.candidates.is_empty());
        {
            let mut config = state.0.config.write().await;
            config
                .providers
                .iter_mut()
                .find(|provider| provider.id == "provider-a")
                .unwrap()
                .enabled = true;
        }

        state.mark_provider_failure("provider-a", None).await;
        let cooling = state.candidates_for_model("strict-combo").await;
        assert!(cooling.candidates.is_empty());
        assert!(cooling.retry_after_seconds.is_some());
        state.mark_provider_success("provider-a").await;

        {
            let mut config = state.0.config.write().await;
            config.providers[0].models[0].capabilities = Some(vec![ModelCapability::Images]);
            config.providers[1].models[0].capabilities = Some(vec![ModelCapability::Tools]);
        }
        let incompatible = state
            .candidates_for_request("strict-combo", &[ModelCapability::Tools])
            .await;
        assert!(incompatible.candidates.is_empty());
        assert_eq!(incompatible.capability_excluded, 1);

        state
            .save_model_price(ModelPrice {
                model: "shared-model".to_owned(),
                input_usd_per_million: 2.0,
                output_usd_per_million: 4.0,
            })
            .await
            .unwrap();
        state
            .record(usage_event(
                "strict-cap-request",
                "provider-a",
                "shared-model",
                500_000,
                0,
                true,
                true,
            ))
            .await;
        state.0.config.write().await.providers[0].monthly_budget_usd = Some(1.0);
        let capped = state.candidates_for_model("strict-combo").await;
        assert!(capped.candidates.is_empty());
        assert_eq!(capped.budget_limited, 1);
    }

    #[tokio::test]
    async fn round_robin_combo_rotates_the_start_and_fallback_order() {
        let state = test_state();
        state.0.config.write().await.combos.push(ModelCombo {
            id: "combo-rr".to_owned(),
            sticky_limit: 1,
            name: "rotating-combo".to_owned(),
            strategy: ComboStrategy::RoundRobin,
            targets: vec![
                ComboTarget {
                    provider_id: "provider-a".to_owned(),
                    model_alias: "shared-model".to_owned(),
                    enabled: true,
                },
                ComboTarget {
                    provider_id: "provider-b".to_owned(),
                    model_alias: "shared-model".to_owned(),
                    enabled: true,
                },
            ],
        });

        for expected in [
            ["provider-a", "provider-b"],
            ["provider-b", "provider-a"],
            ["provider-a", "provider-b"],
        ] {
            let route = state.candidates_for_model("rotating-combo").await;
            assert_eq!(
                route
                    .candidates
                    .iter()
                    .map(|(provider, _)| provider.id.as_str())
                    .collect::<Vec<_>>(),
                expected
            );
        }
    }

    #[tokio::test]
    async fn round_robin_sticky_limit_two_keeps_each_start_for_two_requests() {
        let state = test_state();
        state.0.config.write().await.combos.push(ModelCombo {
            id: "combo-rr-sticky-two".to_owned(),
            sticky_limit: 2,
            name: "sticky-two-combo".to_owned(),
            strategy: ComboStrategy::RoundRobin,
            targets: vec![
                ComboTarget {
                    provider_id: "provider-a".to_owned(),
                    model_alias: "shared-model".to_owned(),
                    enabled: true,
                },
                ComboTarget {
                    provider_id: "provider-b".to_owned(),
                    model_alias: "shared-model".to_owned(),
                    enabled: true,
                },
            ],
        });

        for expected in [
            ["provider-a", "provider-b"],
            ["provider-a", "provider-b"],
            ["provider-b", "provider-a"],
            ["provider-b", "provider-a"],
            ["provider-a", "provider-b"],
        ] {
            let route = state.candidates_for_model("sticky-two-combo").await;
            assert_eq!(
                route
                    .candidates
                    .iter()
                    .map(|(provider, _)| provider.id.as_str())
                    .collect::<Vec<_>>(),
                expected
            );
        }
    }

    #[tokio::test]
    async fn smart_combo_uses_recent_reliability_then_success_latency_and_keeps_cold_order() {
        let state = test_state();
        let target_b = ComboTarget {
            provider_id: "provider-b".to_owned(),
            model_alias: "shared-model".to_owned(),
            enabled: true,
        };
        let target_a = ComboTarget {
            provider_id: "provider-a".to_owned(),
            model_alias: "shared-model".to_owned(),
            enabled: true,
        };
        state.0.config.write().await.combos = vec![
            ModelCombo {
                id: "smart-reliable".to_owned(),
                sticky_limit: 1,
                name: "smart-reliable".to_owned(),
                strategy: ComboStrategy::Smart,
                targets: vec![target_b.clone(), target_a.clone()],
            },
            ModelCombo {
                id: "smart-fast".to_owned(),
                sticky_limit: 1,
                name: "smart-fast".to_owned(),
                strategy: ComboStrategy::Smart,
                targets: vec![target_b.clone(), target_a.clone()],
            },
            ModelCombo {
                id: "smart-cold".to_owned(),
                sticky_limit: 1,
                name: "smart-cold".to_owned(),
                strategy: ComboStrategy::Smart,
                targets: vec![target_b, target_a],
            },
        ];
        let now = Utc::now().to_rfc3339();
        for index in 0..10 {
            let a_outcome = if index < 8 { "success" } else { "failure" };
            let b_outcome = if index < 2 { "success" } else { "failure" };
            state
                .record(route_history_event(
                    &format!("reliable-a-{index}"),
                    "smart-reliable",
                    "provider-a",
                    a_outcome,
                    250,
                    now.clone(),
                ))
                .await;
            state
                .record(route_history_event(
                    &format!("reliable-b-{index}"),
                    "smart-reliable",
                    "provider-b",
                    b_outcome,
                    40,
                    now.clone(),
                ))
                .await;
        }
        for index in 0..4 {
            state
                .record(route_history_event(
                    &format!("fast-a-{index}"),
                    "smart-fast",
                    "provider-a",
                    "success",
                    100,
                    now.clone(),
                ))
                .await;
            state
                .record(route_history_event(
                    &format!("fast-b-{index}"),
                    "smart-fast",
                    "provider-b",
                    "success",
                    800,
                    now.clone(),
                ))
                .await;
        }
        let old = (Utc::now() - chrono::Duration::days(8)).to_rfc3339();
        state
            .record(route_history_event(
                "cold-old-success",
                "smart-cold",
                "provider-a",
                "success",
                5,
                old,
            ))
            .await;

        let reliable = state.candidates_for_model("smart-reliable").await;
        assert_eq!(reliable.candidates[0].0.id, "provider-a");
        let fast = state.candidates_for_model("smart-fast").await;
        assert_eq!(fast.candidates[0].0.id, "provider-a");
        let cold = state.candidates_for_model("smart-cold").await;
        assert_eq!(cold.candidates[0].0.id, "provider-b");
        let no_latency = ComboRouteMetric {
            attempts: 2,
            successes: 1,
            p95_success_ms: None,
        };
        let known_latency = ComboRouteMetric {
            p95_success_ms: Some(100),
            ..no_latency
        };
        assert_eq!(
            compare_combo_route_metrics(Some(&no_latency), Some(&known_latency)),
            Ordering::Equal
        );
    }

    #[tokio::test]
    async fn smart_combo_skips_fresh_exhausted_generic_provider_quota() {
        let state = test_state();
        state.0.config.write().await.combos.push(ModelCombo {
            id: "smart-quota".to_owned(),
            sticky_limit: 1,
            name: "smart-quota".to_owned(),
            strategy: ComboStrategy::Smart,
            targets: vec![
                ComboTarget {
                    provider_id: "provider-a".to_owned(),
                    model_alias: "shared-model".to_owned(),
                    enabled: true,
                },
                ComboTarget {
                    provider_id: "provider-b".to_owned(),
                    model_alias: "shared-model".to_owned(),
                    enabled: true,
                },
            ],
        });
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("ratelimit-remaining", "0".parse().unwrap());
        headers.insert("ratelimit-reset", "40".parse().unwrap());
        state.observe_provider_quota("provider-a", &headers).await;

        let route = state.candidates_for_model("smart-quota").await;
        assert_eq!(route.candidates.len(), 1);
        assert_eq!(route.candidates[0].0.id, "provider-b");
        assert_eq!(route.retry_after_seconds, None);
    }

    #[tokio::test]
    async fn smart_combo_quota_exhaustion_does_not_mask_other_cooldowns() {
        let state = test_state();
        state.0.config.write().await.combos.push(ModelCombo {
            id: "smart-quota-cooldown".to_owned(),
            sticky_limit: 1,
            name: "smart-quota-cooldown".to_owned(),
            strategy: ComboStrategy::Smart,
            targets: vec![
                ComboTarget {
                    provider_id: "provider-a".to_owned(),
                    model_alias: "shared-model".to_owned(),
                    enabled: true,
                },
                ComboTarget {
                    provider_id: "provider-b".to_owned(),
                    model_alias: "shared-model".to_owned(),
                    enabled: true,
                },
            ],
        });
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("ratelimit-remaining", "0".parse().unwrap());
        headers.insert("ratelimit-reset", "40".parse().unwrap());
        state.observe_provider_quota("provider-a", &headers).await;
        state
            .mark_provider_failure("provider-b", Some(Duration::from_secs(20)))
            .await;

        let route = state.candidates_for_model("smart-quota-cooldown").await;
        assert!(route.candidates.is_empty());
        assert_eq!(route.quota_retry_after_seconds, None);
        assert!(
            route
                .retry_after_seconds
                .is_some_and(|seconds| (1..=20).contains(&seconds))
        );
    }

    #[tokio::test]
    async fn provider_quota_gating_does_not_change_other_combo_strategies() {
        let state = test_state();
        let targets = vec![
            ComboTarget {
                provider_id: "provider-a".to_owned(),
                model_alias: "shared-model".to_owned(),
                enabled: true,
            },
            ComboTarget {
                provider_id: "provider-b".to_owned(),
                model_alias: "shared-model".to_owned(),
                enabled: true,
            },
        ];
        state.0.config.write().await.combos = vec![
            ModelCombo {
                id: "sequential-quota".to_owned(),
                sticky_limit: 1,
                name: "sequential-quota".to_owned(),
                strategy: ComboStrategy::Sequential,
                targets: targets.clone(),
            },
            ModelCombo {
                id: "strict-quota".to_owned(),
                sticky_limit: 1,
                name: "strict-quota".to_owned(),
                strategy: ComboStrategy::Strict,
                targets,
            },
        ];
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("ratelimit-remaining", "0".parse().unwrap());
        headers.insert("ratelimit-reset", "45".parse().unwrap());
        state.observe_provider_quota("provider-a", &headers).await;

        let sequential = state.candidates_for_model("sequential-quota").await;
        assert_eq!(sequential.candidates.len(), 2);
        assert_eq!(sequential.candidates[0].0.id, "provider-a");
        let strict = state.candidates_for_model("strict-quota").await;
        assert_eq!(strict.candidates.len(), 1);
        assert_eq!(strict.candidates[0].0.id, "provider-a");
    }

    #[tokio::test]
    async fn smart_combo_prefers_quota_headroom_then_earlier_reset_after_route_metrics() {
        let state = test_state();
        state.0.config.write().await.combos.push(ModelCombo {
            id: "smart-quota-score".to_owned(),
            sticky_limit: 1,
            name: "smart-quota-score".to_owned(),
            strategy: ComboStrategy::Smart,
            targets: vec![
                ComboTarget {
                    provider_id: "provider-a".to_owned(),
                    model_alias: "shared-model".to_owned(),
                    enabled: true,
                },
                ComboTarget {
                    provider_id: "provider-b".to_owned(),
                    model_alias: "shared-model".to_owned(),
                    enabled: true,
                },
            ],
        });
        let mut a_headers = reqwest::header::HeaderMap::new();
        a_headers.insert("ratelimit-limit", "100".parse().unwrap());
        a_headers.insert("ratelimit-remaining", "50".parse().unwrap());
        a_headers.insert("ratelimit-reset", "300".parse().unwrap());
        let mut b_headers = reqwest::header::HeaderMap::new();
        b_headers.insert("ratelimit-limit", "100".parse().unwrap());
        b_headers.insert("ratelimit-remaining", "80".parse().unwrap());
        b_headers.insert("ratelimit-reset", "120".parse().unwrap());
        state.observe_provider_quota("provider-a", &a_headers).await;
        state.observe_provider_quota("provider-b", &b_headers).await;

        let headroom = state.candidates_for_model("smart-quota-score").await;
        assert_eq!(headroom.candidates[0].0.id, "provider-b");

        a_headers.insert("ratelimit-remaining", "50".parse().unwrap());
        b_headers.insert("ratelimit-remaining", "50".parse().unwrap());
        a_headers.insert("ratelimit-reset", "300".parse().unwrap());
        b_headers.insert("ratelimit-reset", "60".parse().unwrap());
        state.observe_provider_quota("provider-a", &a_headers).await;
        state.observe_provider_quota("provider-b", &b_headers).await;

        let reset = state.candidates_for_model("smart-quota-score").await;
        assert_eq!(reset.candidates[0].0.id, "provider-b");
    }

    #[tokio::test]
    async fn smart_combo_ignores_stale_and_vendor_scoped_quota_for_routing() {
        let state = test_state();
        state.0.config.write().await.combos.push(ModelCombo {
            id: "smart-quota-unknown".to_owned(),
            sticky_limit: 1,
            name: "smart-quota-unknown".to_owned(),
            strategy: ComboStrategy::Smart,
            targets: vec![
                ComboTarget {
                    provider_id: "provider-a".to_owned(),
                    model_alias: "shared-model".to_owned(),
                    enabled: true,
                },
                ComboTarget {
                    provider_id: "provider-b".to_owned(),
                    model_alias: "shared-model".to_owned(),
                    enabled: true,
                },
            ],
        });
        let mut vendor_headers = reqwest::header::HeaderMap::new();
        vendor_headers.insert("x-ratelimit-remaining-tokens", "0".parse().unwrap());
        state
            .observe_provider_quota("provider-a", &vendor_headers)
            .await;
        let mut exhausted_headers = reqwest::header::HeaderMap::new();
        exhausted_headers.insert("ratelimit-remaining", "0".parse().unwrap());
        exhausted_headers.insert("ratelimit-reset", "60".parse().unwrap());
        state
            .observe_provider_quota("provider-b", &exhausted_headers)
            .await;
        {
            let mut statuses = state.0.quota_status.lock().await;
            statuses.get_mut("provider-b").unwrap().updated_at =
                Some(Utc::now() - chrono::Duration::minutes(6));
        }

        let route = state.candidates_for_model("smart-quota-unknown").await;
        assert_eq!(
            route
                .candidates
                .iter()
                .map(|(provider, _)| provider.id.as_str())
                .collect::<Vec<_>>(),
            ["provider-a", "provider-b"]
        );
    }

    #[tokio::test]
    async fn concurrent_round_robin_combo_requests_advance_rotation_atomically() {
        let state = test_state();
        state.0.config.write().await.combos.push(ModelCombo {
            id: "combo-concurrent".to_owned(),
            sticky_limit: 1,
            name: "concurrent-combo".to_owned(),
            strategy: ComboStrategy::RoundRobin,
            targets: vec![
                ComboTarget {
                    provider_id: "provider-a".to_owned(),
                    model_alias: "shared-model".to_owned(),
                    enabled: true,
                },
                ComboTarget {
                    provider_id: "provider-b".to_owned(),
                    model_alias: "shared-model".to_owned(),
                    enabled: true,
                },
            ],
        });

        let requests = (0..40).map(|_| {
            let state = state.clone();
            tokio::spawn(async move { state.candidates_for_model("concurrent-combo").await })
        });
        let routes = futures_util::future::join_all(requests)
            .await
            .into_iter()
            .map(Result::unwrap)
            .collect::<Vec<_>>();
        let starts_a = routes
            .iter()
            .filter(|route| route.candidates[0].0.id == "provider-a")
            .count();
        let starts_b = routes
            .iter()
            .filter(|route| route.candidates[0].0.id == "provider-b")
            .count();

        assert_eq!(starts_a, 20);
        assert_eq!(starts_b, 20);
        assert!(routes.iter().all(|route| {
            route.candidates.len() == 2 && route.candidates[0].0.id != route.candidates[1].0.id
        }));
    }

    #[tokio::test]
    async fn expired_cooldown_preserves_backoff_count() {
        let state = test_state();
        state.mark_provider_failure("provider-a", None).await;
        {
            let mut cooldowns = state.0.cooldowns.lock().await;
            cooldowns.get_mut("provider-a").unwrap().until =
                Instant::now() - Duration::from_secs(1);
        }

        let route = state.candidates_for_model("shared-model").await;
        assert_eq!(route.candidates.len(), 2);
        let expired = state.provider_runtime_status("provider-a").await;
        assert_eq!(expired.cooldown_remaining_seconds, None);
        assert_eq!(expired.consecutive_failures, 1);

        state.mark_provider_failure("provider-a", None).await;
        let retried = state.provider_runtime_status("provider-a").await;
        assert_eq!(retried.cooldown_remaining_seconds, Some(4));
        assert_eq!(retried.consecutive_failures, 2);
    }

    #[tokio::test]
    async fn all_cooling_candidates_return_a_bounded_retry_delay() {
        let state = test_state();
        state
            .mark_provider_failure("provider-a", Some(Duration::from_secs(500)))
            .await;
        state
            .mark_provider_failure("provider-b", Some(Duration::from_secs(500)))
            .await;

        let route = state.candidates_for_model("shared-model").await;
        assert!(route.configured);
        assert!(route.candidates.is_empty());
        assert_eq!(route.retry_after_seconds, Some(300));
        assert_eq!(
            state
                .provider_runtime_status("provider-a")
                .await
                .cooldown_remaining_seconds,
            Some(300)
        );
    }

    #[test]
    fn exponential_backoff_is_capped() {
        assert_eq!(cooldown_backoff(1), Duration::from_secs(2));
        assert_eq!(cooldown_backoff(2), Duration::from_secs(4));
        assert_eq!(cooldown_backoff(16), Duration::from_secs(300));
    }

    #[tokio::test]
    async fn analytics_aggregates_by_model_provider_and_day() {
        let state = test_state();
        state
            .record(UsageEvent {
                request_id: "request-1".to_owned(),
                attempt_index: 1,
                at: "2026-12-06T10:00:00+00:00".to_owned(),
                model: "shared-model".to_owned(),
                provider: "provider-a".to_owned(),
                provider_id: "provider-a".to_owned(),
                account_name: "test-account".to_owned(),
                upstream_model: "shared-model".to_owned(),
                outcome: "success".to_owned(),
                http_status: Some(200),
                failure_kind: None,
                input_tokens: 100,
                output_tokens: 25,
                input_tokens_reported: true,
                output_tokens_reported: true,
                cached_input_tokens: Some(27),
                cache_creation_input_tokens: Some(6),
                reasoning_output_tokens: Some(11),
                duration_ms: 140,
            })
            .await;
        state
            .record(UsageEvent {
                request_id: "request-2".to_owned(),
                attempt_index: 1,
                at: "2026-12-06T11:00:00+00:00".to_owned(),
                model: "shared-model".to_owned(),
                provider: "provider-b".to_owned(),
                provider_id: "provider-b".to_owned(),
                account_name: "test-account".to_owned(),
                upstream_model: "shared-model".to_owned(),
                outcome: "failure".to_owned(),
                http_status: Some(429),
                failure_kind: None,
                input_tokens: 0,
                output_tokens: 0,
                input_tokens_reported: false,
                output_tokens_reported: false,
                cached_input_tokens: None,
                cache_creation_input_tokens: None,
                reasoning_output_tokens: None,
                duration_ms: 90,
            })
            .await;

        let data = state.analytics("all").await.unwrap();
        assert_eq!(data["summary"]["requests"], 2);
        assert_eq!(data["summary"]["succeeded"], 1);
        assert_eq!(data["summary"]["failed"], 1);
        assert_eq!(data["summary"]["input_tokens"], 100);
        assert_eq!(data["summary"]["cached_input_tokens"], 27);
        assert_eq!(data["summary"]["cached_input_reported_events"], 1);
        assert_eq!(data["summary"]["cache_creation_input_tokens"], 6);
        assert_eq!(data["summary"]["cache_creation_input_reported_events"], 1);
        assert_eq!(data["summary"]["reasoning_output_tokens"], 11);
        assert_eq!(data["summary"]["reasoning_output_reported_events"], 1);
        assert_eq!(data["by_model"][0]["model"], "shared-model");
        assert_eq!(data["by_model"][0]["cached_input_tokens"], 27);
        assert_eq!(
            data["by_provider"]
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["provider"] == "provider-a")
                .unwrap()["reasoning_output_tokens"],
            11
        );
        assert_eq!(data["by_provider"].as_array().unwrap().len(), 2);
        assert_eq!(data["daily"][0]["date"], "2026-12-06");
        assert_eq!(data["daily"][0]["cache_creation_input_tokens"], 6);
        let db = state.0.usage_db.lock().await;
        let filtered = query_analytics(&db, "test", Some("2026-12-06T10:30:00+00:00")).unwrap();
        assert_eq!(filtered["summary"]["requests"], 1);
        assert_eq!(filtered["by_provider"][0]["provider"], "provider-b");
        assert_eq!(filtered["summary"]["input_tokens"], 0);
        assert_eq!(filtered["summary"]["cached_input_reported_events"], 0);
    }

    #[tokio::test]
    async fn costs_use_configured_rates_and_require_complete_usage() {
        let state = test_state();
        state
            .save_model_price(ModelPrice {
                model: "priced-model".to_owned(),
                input_usd_per_million: 3.0,
                output_usd_per_million: 15.0,
            })
            .await
            .unwrap();
        let event = UsageEvent {
            request_id: "priced-request".to_owned(),
            attempt_index: 1,
            at: "2026-12-06T10:00:00+00:00".to_owned(),
            model: "priced-model".to_owned(),
            provider: "provider-a".to_owned(),
            provider_id: "provider-a".to_owned(),
            account_name: "test-account".to_owned(),
            upstream_model: "priced-model".to_owned(),
            outcome: "success".to_owned(),
            http_status: Some(200),
            failure_kind: None,
            input_tokens: 1_000_000,
            output_tokens: 2_000_000,
            input_tokens_reported: true,
            output_tokens_reported: true,
            cached_input_tokens: None,
            cache_creation_input_tokens: None,
            reasoning_output_tokens: None,
            duration_ms: 10,
        };
        state.record(event.clone()).await;

        let priced = state.analytics("all").await.unwrap();
        assert_eq!(priced["summary"]["estimated_cost_usd"].as_f64(), Some(33.0));
        assert_eq!(
            priced["by_model"][0]["estimated_cost_usd"].as_f64(),
            Some(33.0)
        );
        assert_eq!(
            priced["by_provider"][0]["estimated_cost_usd"].as_f64(),
            Some(33.0)
        );
        assert_eq!(
            priced["daily"][0]["estimated_cost_usd"].as_f64(),
            Some(33.0)
        );

        let mut incomplete = event;
        incomplete.request_id = "missing-output-usage".to_owned();
        incomplete.output_tokens_reported = false;
        state.record(incomplete).await;
        let unavailable = state.analytics("all").await.unwrap();
        assert!(unavailable["summary"]["estimated_cost_usd"].is_null());
        assert!(unavailable["by_model"][0]["estimated_cost_usd"].is_null());
        assert!(unavailable["daily"][0]["estimated_cost_usd"].is_null());
    }

    #[tokio::test]
    async fn unknown_model_price_is_unavailable_even_with_reported_usage() {
        let state = test_state();
        state
            .record(UsageEvent {
                request_id: "unpriced-request".to_owned(),
                attempt_index: 1,
                at: now_iso(),
                model: "no-rate".to_owned(),
                provider: "provider-a".to_owned(),
                provider_id: "provider-a".to_owned(),
                account_name: "test-account".to_owned(),
                upstream_model: "no-rate".to_owned(),
                outcome: "success".to_owned(),
                http_status: Some(200),
                failure_kind: None,
                input_tokens: 12,
                output_tokens: 6,
                input_tokens_reported: true,
                output_tokens_reported: true,
                cached_input_tokens: None,
                cache_creation_input_tokens: None,
                reasoning_output_tokens: None,
                duration_ms: 10,
            })
            .await;

        let analytics = state.analytics("all").await.unwrap();
        assert!(analytics["summary"]["estimated_cost_usd"].is_null());
        assert!(analytics["by_model"][0]["estimated_cost_usd"].is_null());
    }

    #[test]
    fn old_usage_databases_migrate_missing_usage_as_unreported() {
        let path = std::env::temp_dir().join(format!(
            "d-router-usage-legacy-{}.sqlite",
            uuid::Uuid::new_v4()
        ));
        {
            let legacy = Connection::open(&path).unwrap();
            legacy
                .execute_batch(
                    "CREATE TABLE usage_events (
                        id INTEGER PRIMARY KEY AUTOINCREMENT,
                        request_id TEXT NOT NULL,
                        at TEXT NOT NULL,
                        model TEXT NOT NULL,
                        provider TEXT NOT NULL,
                        outcome TEXT NOT NULL,
                        http_status INTEGER,
                        input_tokens INTEGER NOT NULL DEFAULT 0,
                        output_tokens INTEGER NOT NULL DEFAULT 0,
                        duration_ms INTEGER NOT NULL DEFAULT 0
                     );
                     INSERT INTO usage_events
                     (request_id, at, model, provider, outcome, input_tokens, output_tokens)
                     VALUES ('legacy', '2026-12-06T10:00:00+00:00', 'legacy-model', 'provider', 'failure', 0, 0);
                     INSERT INTO usage_events
                     (request_id, at, model, provider, outcome, input_tokens, output_tokens)
                     VALUES ('legacy', '2026-12-06T10:00:01+00:00', 'legacy-model', 'provider', 'success', 21, 9);",
                )
                .unwrap();
        }
        let connection = open_usage_db(&path).unwrap();
        assert_eq!(
            crate::db_backup::list_pre_migration_backups(&path)
                .unwrap()
                .len(),
            1
        );
        let events = query_recent_events(&connection).unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].attempt_index, 2);
        assert_eq!(events[0].input_tokens, 21);
        assert_eq!(events[0].cached_input_tokens, None);
        assert_eq!(events[0].cache_creation_input_tokens, None);
        assert_eq!(events[0].reasoning_output_tokens, None);
        assert_eq!(events[1].attempt_index, 1);
        assert!(!events[0].input_tokens_reported);
        assert!(!events[0].output_tokens_reported);
        let backup = crate::db_backup::list_pre_migration_backups(&path)
            .unwrap()
            .pop()
            .unwrap();
        let backup = Connection::open(backup).unwrap();
        let backup_columns = {
            let mut statement = backup.prepare("PRAGMA table_info(usage_events)").unwrap();
            statement
                .query_map([], |row| row.get::<_, String>(1))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
        };
        assert!(
            !backup_columns
                .iter()
                .any(|column| column == "cached_input_tokens")
        );
        assert!(
            !backup_columns
                .iter()
                .any(|column| column == "reasoning_output_tokens")
        );
        drop(backup);
        assert!(
            query_analytics(&connection, "all", None).unwrap()["summary"]["estimated_cost_usd"]
                .is_null()
        );
        drop(connection);
        for backup in crate::db_backup::list_pre_migration_backups(&path).unwrap() {
            let _ = std::fs::remove_file(crate::db_backup::checksum_path(&backup));
            let _ = std::fs::remove_file(backup);
        }
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn quota_snapshot_schema_addition_creates_a_pre_migration_backup() {
        let path = std::env::temp_dir().join(format!(
            "d-router-quota-schema-migration-{}.sqlite",
            uuid::Uuid::new_v4()
        ));
        {
            let database = open_usage_db(&path).unwrap();
            database
                .execute_batch("DROP TABLE quota_snapshots")
                .unwrap();
        }

        let migrated = open_usage_db(&path).unwrap();
        let has_quota_table: bool = migrated
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='quota_snapshots')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(has_quota_table);
        drop(migrated);

        let backups = crate::db_backup::list_pre_migration_backups(&path).unwrap();
        assert_eq!(backups.len(), 1);
        let snapshot = Connection::open(&backups[0]).unwrap();
        let backup_has_quota_table: bool = snapshot
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='quota_snapshots')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!backup_has_quota_table);
        drop(snapshot);

        for backup in backups {
            let _ = std::fs::remove_file(crate::db_backup::checksum_path(&backup));
            let _ = std::fs::remove_file(backup);
        }
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn recent_events_limit_requests_without_truncating_attempts() {
        let connection = open_usage_db(std::path::Path::new(":memory:")).unwrap();
        let event = |request_id: &str, attempt_index: u32, outcome: &str| UsageEvent {
            request_id: request_id.to_owned(),
            attempt_index,
            at: now_iso(),
            model: "trace-model".to_owned(),
            provider: "trace-provider".to_owned(),
            provider_id: "trace-provider-id".to_owned(),
            account_name: "trace-account".to_owned(),
            upstream_model: "trace-upstream".to_owned(),
            outcome: outcome.to_owned(),
            http_status: Some(if outcome == "success" { 200 } else { 503 }),
            failure_kind: (outcome != "success").then(|| "http_error".to_owned()),
            input_tokens: 0,
            output_tokens: 0,
            input_tokens_reported: false,
            output_tokens_reported: false,
            cached_input_tokens: None,
            cache_creation_input_tokens: None,
            reasoning_output_tokens: None,
            duration_ms: 1,
        };
        insert_usage_event(&connection, &event("older-request", 1, "success")).unwrap();
        insert_usage_event(&connection, &event("request-0", 1, "failure")).unwrap();
        insert_usage_event(&connection, &event("request-0", 2, "success")).unwrap();
        for index in 1..200 {
            insert_usage_event(
                &connection,
                &event(&format!("request-{index}"), 1, "success"),
            )
            .unwrap();
        }

        let recent = query_recent_events(&connection).unwrap();
        let request_ids: HashSet<_> = recent
            .iter()
            .map(|event| event.request_id.as_str())
            .collect();
        assert_eq!(request_ids.len(), 200);
        assert_eq!(recent.len(), 201);
        assert!(!request_ids.contains("older-request"));
        assert_eq!(
            recent
                .iter()
                .filter(|event| event.request_id == "request-0")
                .count(),
            2
        );
    }

    #[tokio::test]
    async fn streaming_failure_reclassifies_success_without_inventing_usage() {
        let state = test_state();
        state
            .record(UsageEvent {
                request_id: "broken-stream".to_owned(),
                attempt_index: 1,
                at: now_iso(),
                model: "shared-model".to_owned(),
                provider: "provider-a".to_owned(),
                provider_id: "provider-a".to_owned(),
                account_name: "test-account".to_owned(),
                upstream_model: "shared-model".to_owned(),
                outcome: "success".to_owned(),
                http_status: Some(200),
                failure_kind: None,
                input_tokens: 0,
                output_tokens: 0,
                input_tokens_reported: false,
                output_tokens_reported: false,
                cached_input_tokens: None,
                cache_creation_input_tokens: None,
                reasoning_output_tokens: None,
                duration_ms: 42,
            })
            .await;

        state
            .update_stream_failure("broken-stream", "provider-a", 125)
            .await;

        let analytics = state.analytics("all").await.unwrap();
        assert_eq!(analytics["summary"]["requests"], 1);
        assert_eq!(analytics["summary"]["succeeded"], 0);
        assert_eq!(analytics["summary"]["failed"], 1);
        assert_eq!(analytics["summary"]["input_tokens"], 0);
        let recent = state.recent_events().await;
        assert_eq!(recent[0].outcome, "failure");
        assert_eq!(recent[0].failure_kind.as_deref(), Some("stream_error"));
        assert_eq!(recent[0].duration_ms, 125);
        assert!(!recent[0].input_tokens_reported);
        assert!(!recent[0].output_tokens_reported);
    }

    #[tokio::test]
    async fn streaming_usage_updates_aggregate_metadata_without_payload_columns() {
        let state = test_state();
        state
            .record(UsageEvent {
                request_id: "stream-request".to_owned(),
                attempt_index: 1,
                at: now_iso(),
                model: "shared-model".to_owned(),
                provider: "provider-a".to_owned(),
                provider_id: "provider-a".to_owned(),
                account_name: "test-account".to_owned(),
                upstream_model: "shared-model".to_owned(),
                outcome: "success".to_owned(),
                http_status: Some(200),
                failure_kind: None,
                input_tokens: 0,
                output_tokens: 0,
                input_tokens_reported: false,
                output_tokens_reported: false,
                cached_input_tokens: None,
                cache_creation_input_tokens: None,
                reasoning_output_tokens: None,
                duration_ms: 42,
            })
            .await;
        state
            .update_stream_usage(
                "stream-request",
                "provider-a",
                TokenUsage {
                    input_tokens: 17,
                    output_tokens: 8,
                    input_tokens_reported: true,
                    output_tokens_reported: true,
                    cached_input_tokens: Some(5),
                    cache_creation_input_tokens: Some(3),
                    reasoning_output_tokens: Some(2),
                },
            )
            .await;

        let analytics = state.analytics("all").await.unwrap();
        assert_eq!(analytics["summary"]["requests"], 1);
        assert_eq!(analytics["summary"]["input_tokens"], 17);
        assert_eq!(analytics["summary"]["output_tokens"], 8);
        assert_eq!(analytics["summary"]["cached_input_tokens"], 5);
        assert_eq!(analytics["summary"]["cache_creation_input_tokens"], 3);
        assert_eq!(analytics["summary"]["reasoning_output_tokens"], 2);
        let recent = state.recent_events().await;
        assert_eq!(recent[0].input_tokens, 17);
        assert_eq!(recent[0].output_tokens, 8);
        assert_eq!(recent[0].cached_input_tokens, Some(5));
        assert_eq!(recent[0].cache_creation_input_tokens, Some(3));
        assert_eq!(recent[0].reasoning_output_tokens, Some(2));

        let db = state.0.usage_db.lock().await;
        let mut statement = db.prepare("PRAGMA table_info(usage_events)").unwrap();
        let columns = statement
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(
            columns,
            [
                "id",
                "request_id",
                "attempt_index",
                "at",
                "model",
                "provider",
                "provider_id",
                "account_name",
                "upstream_model",
                "outcome",
                "http_status",
                "failure_kind",
                "input_tokens",
                "output_tokens",
                "input_tokens_reported",
                "output_tokens_reported",
                "cached_input_tokens",
                "cache_creation_input_tokens",
                "reasoning_output_tokens",
                "duration_ms"
            ]
        );
    }

    #[tokio::test]
    async fn latency_dashboard_reports_exact_nearest_rank_percentiles_and_skips_unmeasured_samples()
    {
        let state = test_state();
        let fixtures = [
            ("latency-1", "provider-a", "shared-model", 100, "success"),
            ("latency-2", "provider-a", "shared-model", 200, "success"),
            ("latency-3", "provider-a", "shared-model", 400, "failure"),
            ("latency-4", "provider-a", "shared-model", 900, "success"),
            ("latency-5", "provider-a", "shared-model", 0, "failure"),
            ("latency-6", "provider-b", "other-model", 60, "success"),
        ];
        for (request_id, provider_id, model, duration_ms, outcome) in fixtures {
            let mut event = usage_event(request_id, provider_id, model, 0, 0, false, false);
            event.duration_ms = duration_ms;
            event.outcome = outcome.to_owned();
            event.http_status = (outcome == "success").then_some(200);
            state.record(event).await;
        }

        let latency = state.latency("all").await.unwrap();
        assert_eq!(latency["summary"]["attempts"], 6);
        assert_eq!(latency["summary"]["succeeded"], 4);
        assert_eq!(latency["summary"]["failed"], 2);
        assert_eq!(latency["summary"]["latency_samples"], 5);
        assert_eq!(latency["summary"]["p50_ms"], 200);
        assert_eq!(latency["summary"]["p95_ms"], 900);
        let success_rate = latency["summary"]["success_rate_percent"].as_f64().unwrap();
        assert!((success_rate - (4.0 / 6.0 * 100.0)).abs() < 1e-10);
        assert_eq!(latency["by_provider"][0]["name"], "provider-a");
        assert_eq!(latency["by_provider"][0]["p50_ms"], 200);
        assert_eq!(latency["by_provider"][0]["p95_ms"], 900);
        assert_eq!(latency["by_provider"][0]["latency_samples"], 4);
        assert_eq!(latency["by_model"][0]["name"], "shared-model");
        assert_eq!(latency["by_model"][0]["attempts"], 5);
        assert_eq!(latency["by_model"][1]["p50_ms"], 60);
    }

    #[test]
    fn usage_history_survives_reopening_database() {
        let path =
            std::env::temp_dir().join(format!("d-router-usage-{}.sqlite", uuid::Uuid::new_v4()));
        let event = UsageEvent {
            request_id: "persisted-request".to_owned(),
            attempt_index: 1,
            at: now_iso(),
            model: "persisted-model".to_owned(),
            provider: "persisted-provider".to_owned(),
            provider_id: "persisted-provider".to_owned(),
            account_name: "test-account".to_owned(),
            upstream_model: "persisted-model".to_owned(),
            outcome: "success".to_owned(),
            http_status: Some(200),
            failure_kind: None,
            input_tokens: 321,
            output_tokens: 123,
            input_tokens_reported: true,
            output_tokens_reported: true,
            cached_input_tokens: None,
            cache_creation_input_tokens: None,
            reasoning_output_tokens: None,
            duration_ms: 456,
        };
        {
            let connection = open_usage_db(&path).unwrap();
            insert_usage_event(&connection, &event).unwrap();
        }
        let connection = open_usage_db(&path).unwrap();
        assert!(
            crate::db_backup::list_pre_migration_backups(&path)
                .unwrap()
                .is_empty()
        );
        let totals = query_totals(&connection, None).unwrap();
        assert_eq!(totals.requests, 1);
        assert_eq!(totals.input_tokens, 321);
        assert_eq!(
            query_recent_events(&connection).unwrap()[0].request_id,
            "persisted-request"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        drop(connection);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn quota_status_is_scoped_to_the_provider_that_returned_headers() {
        let state = test_state();
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            "ratelimit-remaining",
            reqwest::header::HeaderValue::from_static("9"),
        );

        state.observe_provider_quota("provider-a", &headers).await;

        assert_eq!(
            state
                .provider_quota_status("provider-a")
                .await
                .and_then(|status| status.remaining),
            Some(9)
        );
        assert!(state.provider_quota_status("provider-b").await.is_none());
    }

    #[tokio::test]
    async fn account_quota_status_is_scoped_to_provider_and_account() {
        let state = test_state();
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            "ratelimit-remaining",
            reqwest::header::HeaderValue::from_static("4"),
        );
        state
            .observe_account_quota("provider-a", "account-one", &headers)
            .await;

        assert_eq!(
            state
                .account_quota_status("provider-a", "account-one")
                .await
                .and_then(|status| status.remaining),
            Some(4)
        );
        assert!(
            state
                .account_quota_status("provider-a", "account-two")
                .await
                .is_none()
        );
        assert!(
            state
                .account_quota_status("provider-b", "account-one")
                .await
                .is_none()
        );
        assert!(state.provider_quota_status("provider-a").await.is_none());
    }

    #[tokio::test]
    async fn persisted_quota_snapshots_survive_restart_with_the_exhaustion_deadline() {
        let mut provider = test_provider("provider-a");
        provider.accounts = vec![account("account-a", 0)];
        let config = AppConfig {
            providers: vec![provider],
            ..AppConfig::default()
        };
        let database_path = std::env::temp_dir().join(format!(
            "d-router-quota-restart-{}.sqlite",
            uuid::Uuid::new_v4()
        ));
        let state = test_state_with_database(config.clone(), PathBuf::new(), &database_path);
        let mut provider_headers = reqwest::header::HeaderMap::new();
        provider_headers.insert(
            "ratelimit-remaining",
            reqwest::header::HeaderValue::from_static("11"),
        );
        state
            .observe_provider_quota("provider-a", &provider_headers)
            .await;
        let mut account_headers = reqwest::header::HeaderMap::new();
        account_headers.insert(
            "ratelimit-remaining",
            reqwest::header::HeaderValue::from_static("0"),
        );
        account_headers.insert(
            "ratelimit-reset",
            reqwest::header::HeaderValue::from_static("240"),
        );
        account_headers.insert(
            "x-ratelimit-remaining-project-tokens",
            reqwest::header::HeaderValue::from_static("321"),
        );
        account_headers.insert(
            "x-ratelimit-reset-project-tokens",
            reqwest::header::HeaderValue::from_static("120s"),
        );
        account_headers.insert(
            "anthropic-workspace-id",
            reqwest::header::HeaderValue::from_static("workspace-restart-123"),
        );
        state
            .observe_account_quota("provider-a", "account-a", &account_headers)
            .await;
        drop(state);

        let restarted = test_state_with_database(config, PathBuf::new(), &database_path);
        let provider_status = restarted.provider_quota_status("provider-a").await.unwrap();
        assert_eq!(provider_status.remaining, Some(11));
        assert!(!provider_status.stale);
        let account_status = restarted
            .account_quota_status("provider-a", "account-a")
            .await
            .unwrap();
        assert_eq!(account_status.remaining, Some(0));
        assert_eq!(
            account_status.project_tokens.as_ref().unwrap().remaining,
            Some(321)
        );
        assert_eq!(
            account_status.workspace_id.as_deref(),
            Some("workspace-restart-123")
        );
        assert!(!account_status.stale);
        let provider = restarted.find_provider("provider-a").await.unwrap();
        let (eligible, retry_after) = restarted.account_candidates(&provider).await;
        assert!(eligible.is_empty());
        assert!(retry_after.is_some_and(|seconds| (1..=240).contains(&seconds)));

        drop(restarted);
        let _ = std::fs::remove_file(database_path);
    }

    #[tokio::test]
    async fn stale_account_quota_remains_visible_but_does_not_block_routing() {
        let mut provider = test_provider("provider-a");
        provider.accounts = vec![account("account-a", 0)];
        let config = AppConfig {
            providers: vec![provider],
            ..AppConfig::default()
        };
        let state = AppState::test_with_config(config, PathBuf::new());
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            "ratelimit-remaining",
            reqwest::header::HeaderValue::from_static("0"),
        );
        headers.insert(
            "ratelimit-reset",
            reqwest::header::HeaderValue::from_static("240"),
        );
        state
            .observe_account_quota("provider-a", "account-a", &headers)
            .await;
        state
            .0
            .account_quota_status
            .lock()
            .await
            .get_mut(&("provider-a".to_owned(), "account-a".to_owned()))
            .unwrap()
            .updated_at = Some(Utc::now() - chrono::Duration::seconds(301));

        let status = state
            .account_quota_status("provider-a", "account-a")
            .await
            .unwrap();
        assert!(status.stale);
        assert_eq!(status.remaining, Some(0));
        let provider = state.find_provider("provider-a").await.unwrap();
        let (eligible, retry_after) = state.account_candidates(&provider).await;
        assert_eq!(eligible.len(), 1);
        assert!(retry_after.is_none());
    }

    #[test]
    fn malformed_persisted_quota_rows_are_skipped_without_losing_valid_rows() {
        let database_path = std::env::temp_dir().join(format!(
            "d-router-quota-malformed-{}.sqlite",
            uuid::Uuid::new_v4()
        ));
        let database = open_usage_db(&database_path).unwrap();
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            "ratelimit-remaining",
            reqwest::header::HeaderValue::from_static("6"),
        );
        let mut valid_status = QuotaStatus::default();
        assert!(valid_status.observe_headers(&headers, Utc::now()));
        upsert_quota_snapshot(
            &database,
            QUOTA_ACCOUNT_SCOPE,
            "provider-a",
            "valid-account",
            &valid_status,
        )
        .unwrap();
        database
            .execute(
                "INSERT INTO quota_snapshots (scope, provider_id, account_id, snapshot_json)
                 VALUES (?1, ?2, ?3, ?4)",
                params![QUOTA_ACCOUNT_SCOPE, "provider-a", "broken-json", "{"],
            )
            .unwrap();
        database
            .execute(
                "INSERT INTO quota_snapshots (scope, provider_id, account_id, snapshot_json)
                 VALUES (?1, ?2, ?3, ?4)",
                params![
                    QUOTA_ACCOUNT_SCOPE,
                    "provider-a",
                    "missing-time",
                    r#"{"status":{},"exhausted_until":null}"#
                ],
            )
            .unwrap();
        let (providers, accounts) = load_quota_snapshots(&database).unwrap();
        assert!(providers.is_empty());
        assert_eq!(
            accounts[&(String::from("provider-a"), String::from("valid-account"))].remaining,
            Some(6)
        );
        assert!(!accounts.contains_key(&(String::from("provider-a"), String::from("broken-json"))));
        assert!(
            !accounts.contains_key(&(String::from("provider-a"), String::from("missing-time")))
        );

        drop(database);
        let _ = std::fs::remove_file(database_path);
    }

    #[tokio::test]
    async fn account_quota_is_cleared_when_account_or_provider_is_removed_or_replaced() {
        let mut provider = test_provider("provider-a");
        provider.accounts = vec![account("account-a", 0)];
        let config = AppConfig {
            providers: vec![provider, test_provider("provider-b")],
            ..AppConfig::default()
        };
        let config_path = std::env::temp_dir().join(format!(
            "d-router-account-quota-{}.json",
            uuid::Uuid::new_v4()
        ));
        let state = AppState::test_with_config(config, config_path.clone());
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            "ratelimit-remaining",
            reqwest::header::HeaderValue::from_static("7"),
        );

        state
            .observe_account_quota("provider-a", "account-a", &headers)
            .await;
        assert_eq!(quota_snapshot_row_count(&state).await, 1);
        assert!(
            state
                .account_quota_status("provider-a", "account-a")
                .await
                .is_some()
        );
        state
            .mark_account_model_failure(
                "provider-a",
                "account-a",
                "shared-model",
                Duration::from_secs(60),
            )
            .await;
        assert!(
            state
                .replace_account("provider-a", account("account-a", 1))
                .await
                .unwrap()
        );
        assert_eq!(quota_snapshot_row_count(&state).await, 0);
        assert!(
            state
                .account_quota_status("provider-a", "account-a")
                .await
                .is_none()
        );
        assert_eq!(
            state
                .account_model_cooldown_remaining_seconds(
                    "provider-a",
                    "account-a",
                    "shared-model",
                )
                .await,
            None
        );

        state
            .observe_account_quota("provider-a", "account-a", &headers)
            .await;
        assert_eq!(quota_snapshot_row_count(&state).await, 1);
        state
            .mark_account_model_failure(
                "provider-a",
                "account-a",
                "shared-model",
                Duration::from_secs(60),
            )
            .await;
        assert!(
            state
                .delete_account("provider-a", "account-a")
                .await
                .unwrap()
        );
        assert!(
            state
                .account_quota_status("provider-a", "account-a")
                .await
                .is_none()
        );
        assert_eq!(
            state
                .account_model_cooldown_remaining_seconds(
                    "provider-a",
                    "account-a",
                    "shared-model",
                )
                .await,
            None
        );
        assert_eq!(quota_snapshot_row_count(&state).await, 0);

        state
            .observe_account_quota("provider-a", "stale-account", &headers)
            .await;
        state
            .mark_account_model_failure(
                "provider-a",
                "stale-account",
                "shared-model",
                Duration::from_secs(60),
            )
            .await;
        state.observe_provider_quota("provider-a", &headers).await;
        assert_eq!(quota_snapshot_row_count(&state).await, 2);
        assert!(state.delete_provider("provider-a").await.unwrap());
        assert!(
            state
                .account_quota_status("provider-a", "stale-account")
                .await
                .is_none()
        );
        assert!(state.0.account_model_cooldowns.lock().await.is_empty());
        assert_eq!(quota_snapshot_row_count(&state).await, 0);
        let _ = std::fs::remove_file(config_path);
    }
}
