//! Vendor-neutral usage, quota, cache, pricing, and cost primitives.
//!
//! This module intentionally performs no I/O and stores no credentials or tokens.

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const MAX_CACHE_TTL_SECONDS: i64 = 31_536_000;
const MAX_CACHE_ENTRIES: usize = 4_096;
const MAX_IN_FLIGHT: usize = 128;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WindowKind {
    Recurring,
    Expiry,
    Session,
    Weekly,
    ModelFamily,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct QuotaWindow {
    pub kind: WindowKind,
    pub used: Option<u64>,
    pub remaining: Option<u64>,
    pub total: Option<u64>,
    pub reset_at: Option<DateTime<Utc>>,
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct QuotaInput {
    pub utilization: Option<f64>,
    pub remaining: Option<f64>,
    pub total: Option<f64>,
    pub reset_at: Option<DateTime<Utc>>,
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NormalizeError {
    InvalidNumber,
    InvalidDate,
    Negative,
    NonFinite,
    Overflow,
}

fn finite_nonnegative(value: f64) -> Result<f64, NormalizeError> {
    if !value.is_finite() {
        return Err(NormalizeError::NonFinite);
    }
    if value < 0.0 {
        return Err(NormalizeError::Negative);
    }
    Ok(value)
}

fn rounded_u64(value: f64) -> Result<u64, NormalizeError> {
    let value = finite_nonnegative(value)?;
    if value >= u64::MAX as f64 {
        return Err(NormalizeError::Overflow);
    }
    let rounded = value.round();
    if rounded >= u64::MAX as f64 {
        return Err(NormalizeError::Overflow);
    }
    Ok(rounded as u64)
}

/// Normalize utilization/remaining/total while preserving absent values and clamping
/// utilization to [0, 1]. Explicit zero remains distinct from absence.
pub fn normalize_quota(kind: WindowKind, input: QuotaInput) -> Result<QuotaWindow, NormalizeError> {
    let total = input.total.map(rounded_u64).transpose()?;
    let remaining = input.remaining.map(rounded_u64).transpose()?;
    let utilization = input.utilization.map(finite_nonnegative).transpose()?;
    let utilization = utilization.map(|v| v.clamp(0.0, 1.0));
    let (remaining, total) = match (remaining, total, utilization) {
        (Some(r), Some(t), _) => (Some(r.min(t)), Some(t)),
        (Some(r), None, Some(u)) if u > 0.0 => (Some(r), Some(rounded_u64(r as f64 / u)?)),
        (None, Some(t), Some(u)) => (Some(rounded_u64((t as f64 * (1.0 - u)).max(0.0))?), Some(t)),
        (None, None, Some(u)) => (Some(rounded_u64((1.0 - u) * 100.0)?), Some(100)),
        (r, t, _) => (r, t),
    };
    let used = match (remaining, total) {
        (Some(r), Some(t)) => Some(t.saturating_sub(r)),
        _ => None,
    };
    Ok(QuotaWindow {
        kind,
        used,
        remaining,
        total,
        reset_at: input.reset_at,
        expires_at: input.expires_at,
    })
}

/// Read common JSON field aliases. Missing fields remain `None`; JSON null is also absent.
pub fn normalize_json(kind: WindowKind, value: &Value) -> Result<QuotaWindow, NormalizeError> {
    fn number(value: Option<&Value>) -> Result<Option<f64>, NormalizeError> {
        match value {
            None | Some(Value::Null) => Ok(None),
            Some(value) => value
                .as_f64()
                .map(Some)
                .ok_or(NormalizeError::InvalidNumber),
        }
    }
    let object = value.as_object().ok_or(NormalizeError::InvalidNumber)?;
    let pick = |names: &[&str]| {
        names
            .iter()
            .filter_map(|name| object.get(*name))
            .find(|value| !value.is_null())
    };
    let date = |names: &[&str]| -> Result<Option<DateTime<Utc>>, NormalizeError> {
        match pick(names) {
            None => Ok(None),
            Some(Value::String(value)) => DateTime::parse_from_rfc3339(value)
                .map(|date| Some(date.with_timezone(&Utc)))
                .map_err(|_| NormalizeError::InvalidDate),
            Some(_) => Err(NormalizeError::InvalidDate),
        }
    };
    let utilization = number(pick(&[
        "utilization",
        "usage",
        "used_percent",
        "percent_used",
    ]))?
    .map(|v| if v > 1.0 { v / 100.0 } else { v });
    normalize_quota(
        kind,
        QuotaInput {
            utilization,
            remaining: number(pick(&["remaining", "remaining_tokens", "left"]))?,
            total: number(pick(&["total", "limit", "quota", "total_tokens"]))?,
            reset_at: date(&["reset_at", "reset", "resets_at"])?,
            expires_at: date(&["expires_at", "expiry", "expires"])?,
        },
    )
}

/// Token counts explicitly reported by an upstream response. Optional fields preserve
/// the distinction between an upstream-reported zero and a field the upstream omitted.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct ReportedUsage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub cache_creation_input_tokens: Option<u64>,
    pub reasoning_output_tokens: Option<u64>,
}

fn first_u64(value: &Value, paths: &[&str]) -> Option<u64> {
    paths
        .iter()
        .filter_map(|path| value.pointer(path))
        .find_map(Value::as_u64)
}

/// Parse common OpenAI Chat, OpenAI Responses, and Anthropic usage envelopes.
/// When vendors expose the same counter through multiple aliases, the first valid
/// path in each list wins; counters are never summed across aliases.
pub fn parse_reported_usage(value: &Value) -> ReportedUsage {
    let usage = value
        .pointer("/response/usage")
        .or_else(|| value.pointer("/message/usage"))
        .or_else(|| value.get("usage"))
        .unwrap_or(value);
    ReportedUsage {
        input_tokens: first_u64(
            usage,
            &["/prompt_tokens", "/input_tokens", "/prompt_eval_count"],
        ),
        output_tokens: first_u64(
            usage,
            &["/completion_tokens", "/output_tokens", "/eval_count"],
        ),
        cached_input_tokens: first_u64(
            usage,
            &[
                "/input_tokens_details/cached_tokens",
                "/prompt_tokens_details/cached_tokens",
                "/prompt_eval_cached_count",
                "/cached_input_tokens",
                "/cache_read_input_tokens",
                "/cached_tokens",
            ],
        ),
        cache_creation_input_tokens: first_u64(
            usage,
            &["/cache_creation_input_tokens", "/cache_write_input_tokens"],
        ),
        reasoning_output_tokens: first_u64(
            usage,
            &[
                "/output_tokens_details/reasoning_tokens",
                "/completion_tokens_details/reasoning_tokens",
                "/reasoning_tokens",
            ],
        ),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CachePolicy {
    pub ttl: Duration,
    pub stale_grace: Duration,
    pub max_entries: usize,
    pub max_in_flight: usize,
}
impl CachePolicy {
    pub fn bounded(
        ttl: Duration,
        stale_grace: Duration,
        max_entries: usize,
        max_in_flight: usize,
    ) -> Option<Self> {
        (ttl >= Duration::zero()
            && ttl <= Duration::seconds(MAX_CACHE_TTL_SECONDS)
            && stale_grace >= Duration::zero()
            && stale_grace <= Duration::seconds(MAX_CACHE_TTL_SECONDS)
            && (1..=MAX_CACHE_ENTRIES).contains(&max_entries)
            && (1..=MAX_IN_FLIGHT).contains(&max_in_flight))
        .then_some(Self {
            ttl,
            stale_grace,
            max_entries,
            max_in_flight,
        })
    }
    pub fn state(
        &self,
        fetched_at: DateTime<Utc>,
        now: DateTime<Utc>,
        request_failed: bool,
    ) -> CacheState {
        let age = now.signed_duration_since(fetched_at);
        if age < Duration::zero() || age <= self.ttl {
            CacheState::Fresh
        } else if request_failed && age <= self.ttl + self.stale_grace {
            CacheState::StaleGood
        } else {
            CacheState::Expired
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheState {
    Fresh,
    StaleGood,
    Expired,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureClass {
    None,
    Transient,
    StaleGood,
    Permanent,
}
pub fn classify_failure(state: CacheState, status: Option<u16>) -> FailureClass {
    if status.is_some_and(|s| (200..400).contains(&s)) {
        return FailureClass::None;
    }
    if status.is_some_and(|s| (400..500).contains(&s) && s != 408 && s != 429) {
        return FailureClass::Permanent;
    }
    if state == CacheState::StaleGood {
        FailureClass::StaleGood
    } else {
        FailureClass::Transient
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct MicroUsd(pub i128);
impl MicroUsd {
    pub fn checked_add(self, rhs: Self) -> Option<Self> {
        self.0.checked_add(rhs.0).map(Self)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct PriceRule {
    pub provider: Option<String>,
    pub model: String,
    pub input_micro_usd_per_million: i128,
    pub output_micro_usd_per_million: i128,
    pub cached_input_micro_usd_per_million: Option<i128>,
    pub reasoning_output_micro_usd_per_million: Option<i128>,
    pub cache_write_micro_usd_per_million: Option<i128>,
    pub long_context_threshold: Option<u64>,
    pub long_context_input_micro_usd_per_million: Option<i128>,
    pub long_context_output_micro_usd_per_million: Option<i128>,
    pub free_namespace: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PriceProvenance {
    ProviderExact,
    Exact,
    Canonical,
    FreeNamespace,
    OrderedGlob,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedPrice {
    pub rule: PriceRule,
    pub provenance: PriceProvenance,
}

fn canonical(model: &str) -> String {
    model.trim().to_ascii_lowercase().replace('_', "-")
}
fn glob(pattern: &str, text: &str) -> bool {
    let (p, t): (Vec<_>, Vec<_>) = (pattern.chars().collect(), text.chars().collect());
    let mut dp = vec![vec![false; t.len() + 1]; p.len() + 1];
    dp[0][0] = true;
    for i in 1..=p.len() {
        if p[i - 1] == '*' {
            dp[i][0] = dp[i - 1][0];
        }
        for j in 1..=t.len() {
            dp[i][j] = if p[i - 1] == '*' {
                dp[i - 1][j] || dp[i][j - 1]
            } else {
                (p[i - 1] == '?' || p[i - 1] == t[j - 1]) && dp[i - 1][j - 1]
            };
        }
    }
    dp[p.len()][t.len()]
}
pub fn resolve_price(
    rules: &[PriceRule],
    provider: Option<&str>,
    model: &str,
) -> Option<ResolvedPrice> {
    if model.is_empty() || model.len() > 512 {
        return None;
    }
    let exact = |r: &&PriceRule| {
        provider.is_some() && r.model == model && r.provider.as_deref() == provider
    };
    if let Some(r) = rules.iter().find(exact) {
        return Some(ResolvedPrice {
            rule: r.clone(),
            provenance: PriceProvenance::ProviderExact,
        });
    }
    if let Some(r) = rules
        .iter()
        .find(|r| r.provider.is_none() && r.model == model)
    {
        return Some(ResolvedPrice {
            rule: r.clone(),
            provenance: PriceProvenance::Exact,
        });
    }
    let c = canonical(model);
    if let Some(r) = rules
        .iter()
        .find(|r| r.provider.is_none() && canonical(&r.model) == c && !r.model.contains('*'))
    {
        return Some(ResolvedPrice {
            rule: r.clone(),
            provenance: PriceProvenance::Canonical,
        });
    }
    if let Some(r) = rules
        .iter()
        .find(|r| r.free_namespace && c.starts_with(&canonical(&r.model)))
    {
        return Some(ResolvedPrice {
            rule: r.clone(),
            provenance: PriceProvenance::FreeNamespace,
        });
    }
    rules
        .iter()
        .find(|r| {
            r.provider.as_deref().is_none()
                && r.model.contains('*')
                && glob(&canonical(&r.model), &c)
        })
        .map(|r| ResolvedPrice {
            rule: r.clone(),
            provenance: PriceProvenance::OrderedGlob,
        })
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct TokenUsage {
    pub input: u64,
    pub output: u64,
    pub cached_input: u64,
    pub reasoning_output: u64,
    pub cache_write: u64,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct CostBreakdown {
    pub input: MicroUsd,
    pub output: MicroUsd,
    pub cached_input: MicroUsd,
    pub reasoning_output: MicroUsd,
    pub cache_write: MicroUsd,
    pub total: MicroUsd,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CostError {
    InvalidRate,
    Overflow,
}
fn charge(tokens: u64, rate: i128) -> Result<MicroUsd, CostError> {
    if rate < 0 {
        return Err(CostError::InvalidRate);
    }
    let n = (tokens as i128)
        .checked_mul(rate)
        .ok_or(CostError::Overflow)?;
    MicroUsd(n.checked_add(500_000).ok_or(CostError::Overflow)? / 1_000_000).into()
}
impl From<MicroUsd> for Result<MicroUsd, CostError> {
    fn from(v: MicroUsd) -> Self {
        Ok(v)
    }
}
pub fn calculate_cost(rule: &PriceRule, usage: TokenUsage) -> Result<CostBreakdown, CostError> {
    let long = rule
        .long_context_threshold
        .is_some_and(|t| usage.input >= t);
    let input_rate = if long {
        rule.long_context_input_micro_usd_per_million
            .unwrap_or(rule.input_micro_usd_per_million)
    } else {
        rule.input_micro_usd_per_million
    };
    let output_rate = if long {
        rule.long_context_output_micro_usd_per_million
            .unwrap_or(rule.output_micro_usd_per_million)
    } else {
        rule.output_micro_usd_per_million
    };
    let cached_tokens = usage.cached_input.min(usage.input);
    let cache_write_tokens = usage
        .cache_write
        .min(usage.input.saturating_sub(cached_tokens));
    let input_tokens = usage
        .input
        .saturating_sub(cached_tokens)
        .saturating_sub(cache_write_tokens);
    let reasoning_tokens = usage.reasoning_output.min(usage.output);
    let regular_output_tokens = usage.output.saturating_sub(reasoning_tokens);
    let input = charge(input_tokens, input_rate)?;
    let output = charge(regular_output_tokens, output_rate)?;
    let cached_input = charge(
        cached_tokens,
        rule.cached_input_micro_usd_per_million
            .unwrap_or(input_rate),
    )?;
    let reasoning_output = charge(
        reasoning_tokens,
        rule.reasoning_output_micro_usd_per_million
            .unwrap_or(output_rate),
    )?;
    let cache_write = charge(
        cache_write_tokens,
        rule.cache_write_micro_usd_per_million.unwrap_or(input_rate),
    )?;
    let total = [input, output, cached_input, reasoning_output, cache_write]
        .iter()
        .try_fold(MicroUsd(0), |a, b| a.checked_add(*b))
        .ok_or(CostError::Overflow)?;
    Ok(CostBreakdown {
        input,
        output,
        cached_input,
        reasoning_output,
        cache_write,
        total,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rule(model: &str) -> PriceRule {
        PriceRule {
            provider: None,
            model: model.into(),
            input_micro_usd_per_million: 1_000_000,
            output_micro_usd_per_million: 2_000_000,
            cached_input_micro_usd_per_million: None,
            reasoning_output_micro_usd_per_million: None,
            cache_write_micro_usd_per_million: None,
            long_context_threshold: None,
            long_context_input_micro_usd_per_million: None,
            long_context_output_micro_usd_per_million: None,
            free_namespace: false,
        }
    }
    #[test]
    fn parses_nested_responses_usage_without_summing_aliases() {
        let parsed = parse_reported_usage(&serde_json::json!({
            "type": "response.completed",
            "response": {"usage": {
                "input_tokens": 100,
                "input_tokens_details": {"cached_tokens": 25},
                "prompt_tokens_details": {"cached_tokens": 80},
                "output_tokens": 40,
                "output_tokens_details": {"reasoning_tokens": 13}
            }}
        }));
        assert_eq!(parsed.input_tokens, Some(100));
        assert_eq!(parsed.output_tokens, Some(40));
        assert_eq!(parsed.cached_input_tokens, Some(25));
        assert_eq!(parsed.reasoning_output_tokens, Some(13));
        assert_eq!(parsed.cache_creation_input_tokens, None);
    }
    #[test]
    fn parses_anthropic_cache_read_and_creation_counts() {
        let parsed = parse_reported_usage(&serde_json::json!({
            "message": {"usage": {
                "input_tokens": 42,
                "output_tokens": 9,
                "cache_read_input_tokens": 12,
                "cache_creation_input_tokens": 7
            }}
        }));
        assert_eq!(parsed.input_tokens, Some(42));
        assert_eq!(parsed.output_tokens, Some(9));
        assert_eq!(parsed.cached_input_tokens, Some(12));
        assert_eq!(parsed.cache_creation_input_tokens, Some(7));
    }

    #[test]
    fn parses_ollama_eval_counts_without_guessing_missing_values() {
        let parsed = parse_reported_usage(&serde_json::json!({
            "model":"qwen-local",
            "prompt_eval_count":12,
            "prompt_eval_cached_count":4,
            "eval_count":5
        }));
        assert_eq!(parsed.input_tokens, Some(12));
        assert_eq!(parsed.output_tokens, Some(5));
        assert_eq!(parsed.cached_input_tokens, Some(4));
        let output_only = parse_reported_usage(&serde_json::json!({"eval_count":0}));
        assert_eq!(output_only.input_tokens, None);
        assert_eq!(output_only.output_tokens, Some(0));
    }

    #[test]
    fn absent_or_malformed_usage_stays_unknown_but_zero_is_reported() {
        let absent = parse_reported_usage(&serde_json::json!({"usage": {}}));
        assert_eq!(absent, ReportedUsage::default());
        let parsed = parse_reported_usage(&serde_json::json!({"usage": {
            "input_tokens": 0,
            "input_tokens_details": {"cached_tokens": -1},
            "cached_tokens": "bad",
            "reasoning_tokens": null
        }}));
        assert_eq!(parsed.input_tokens, Some(0));
        assert_eq!(parsed.cached_input_tokens, None);
        assert_eq!(parsed.reasoning_output_tokens, None);
    }
    #[test]
    fn zero_is_not_missing_and_values_clamp() {
        let q = normalize_quota(
            WindowKind::Recurring,
            QuotaInput {
                utilization: Some(2.0),
                remaining: Some(0.0),
                total: Some(10.0),
                reset_at: None,
                expires_at: None,
            },
        )
        .unwrap();
        assert_eq!(q.remaining, Some(0));
        assert_eq!(q.used, Some(10));
    }
    #[test]
    fn json_normalization_rejects_malformed_typed_values() {
        assert_eq!(
            normalize_json(
                WindowKind::Recurring,
                &serde_json::json!({"remaining":"oops"})
            ),
            Err(NormalizeError::InvalidNumber)
        );
        assert_eq!(
            normalize_json(
                WindowKind::Recurring,
                &serde_json::json!({"reset_at":"not-a-date"})
            ),
            Err(NormalizeError::InvalidDate)
        );
        assert_eq!(
            normalize_json(
                WindowKind::Recurring,
                &serde_json::json!({"utilization":null,"usage":25,"remaining":null})
            )
            .unwrap()
            .remaining,
            Some(75)
        );
    }
    #[test]
    fn utilization_only_is_supported() {
        let q = normalize_quota(
            WindowKind::Session,
            QuotaInput {
                utilization: Some(0.25),
                remaining: None,
                total: None,
                reset_at: None,
                expires_at: None,
            },
        )
        .unwrap();
        assert_eq!(
            (q.used, q.remaining, q.total),
            (Some(25), Some(75), Some(100))
        );
    }
    #[test]
    fn invalid_and_overflow_inputs_are_rejected() {
        assert_eq!(
            normalize_quota(
                WindowKind::Weekly,
                QuotaInput {
                    utilization: Some(f64::NAN),
                    remaining: None,
                    total: None,
                    reset_at: None,
                    expires_at: None
                }
            ),
            Err(NormalizeError::NonFinite)
        );
        assert!(rounded_u64(f64::MAX).is_err());
    }
    #[test]
    fn cache_stale_and_expiry_states() {
        let p = CachePolicy::bounded(Duration::hours(1), Duration::hours(1), 2, 1).unwrap();
        let t = Utc::now();
        assert_eq!(
            p.state(t, t + Duration::minutes(30), true),
            CacheState::Fresh
        );
        assert_eq!(
            p.state(t, t + Duration::minutes(90), true),
            CacheState::StaleGood
        );
        assert_eq!(
            p.state(t, t + Duration::hours(3), true),
            CacheState::Expired
        );
        assert_eq!(
            classify_failure(CacheState::StaleGood, Some(500)),
            FailureClass::StaleGood
        );
        assert_eq!(
            classify_failure(CacheState::Fresh, Some(401)),
            FailureClass::Permanent
        );
        assert_eq!(
            classify_failure(CacheState::Fresh, Some(200)),
            FailureClass::None
        );
    }
    #[test]
    fn cache_limits_are_actually_bounded() {
        assert!(CachePolicy::bounded(Duration::seconds(-1), Duration::zero(), 1, 1).is_none());
        assert!(
            CachePolicy::bounded(Duration::zero(), Duration::zero(), MAX_CACHE_ENTRIES + 1, 1)
                .is_none()
        );
        assert!(
            CachePolicy::bounded(Duration::zero(), Duration::zero(), 1, MAX_IN_FLIGHT + 1)
                .is_none()
        );
        assert!(
            CachePolicy::bounded(
                Duration::seconds(MAX_CACHE_TTL_SECONDS + 1),
                Duration::zero(),
                1,
                1
            )
            .is_none()
        );
    }
    #[test]
    fn precedence_free_namespace_and_glob() {
        let mut a = rule("model-x");
        a.provider = Some("p".into());
        let b = rule("model-x");
        let mut c = rule("vendor/");
        c.free_namespace = true;
        let d = rule("model-*");
        let r = resolve_price(
            &[d.clone(), c.clone(), b.clone(), a.clone()],
            Some("p"),
            "model-x",
        )
        .unwrap();
        assert_eq!(r.provenance, PriceProvenance::ProviderExact);
        let r = resolve_price(&[d, c, b], None, "vendor/foo").unwrap();
        assert_eq!(r.provenance, PriceProvenance::FreeNamespace);
    }
    #[test]
    fn rounding_provenance_and_checked_cost() {
        let mut r = rule("x");
        r.cached_input_micro_usd_per_million = Some(500_000);
        let c = calculate_cost(
            &r,
            TokenUsage {
                input: 1,
                output: 1,
                cached_input: 1,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(c.input, MicroUsd(0));
        assert_eq!(c.cached_input, MicroUsd(1));
        assert_eq!(c.output, MicroUsd(2));
        assert_eq!(c.total, MicroUsd(3));
        assert_eq!(
            resolve_price(&[r], None, "x").unwrap().provenance,
            PriceProvenance::Exact
        );
    }
    #[test]
    fn unknown_price_is_none_and_negative_rate_rejected() {
        assert!(resolve_price(&[rule("x")], None, "y").is_none());
        let mut r = rule("x");
        r.input_micro_usd_per_million = -1;
        assert_eq!(
            calculate_cost(&r, TokenUsage::default()),
            Err(CostError::InvalidRate)
        );
    }
    #[test]
    fn cost_categories_partition_overlapping_token_counters() {
        let mut r = rule("x");
        r.cached_input_micro_usd_per_million = Some(500_000);
        r.cache_write_micro_usd_per_million = Some(250_000);
        r.reasoning_output_micro_usd_per_million = Some(1_000_000);
        let cost = calculate_cost(
            &r,
            TokenUsage {
                input: 10,
                cached_input: 8,
                cache_write: 8,
                output: 10,
                reasoning_output: 8,
            },
        )
        .unwrap();
        assert_eq!(cost.input, MicroUsd(0));
        assert_eq!(cost.cached_input, MicroUsd(4));
        assert_eq!(cost.cache_write, MicroUsd(1));
        assert_eq!(cost.output, MicroUsd(4));
        assert_eq!(cost.reasoning_output, MicroUsd(8));
        assert_eq!(cost.total, MicroUsd(17));
    }
}
