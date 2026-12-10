use chrono::{DateTime, Duration as ChronoDuration, Utc};
use reqwest::header::{HeaderMap, RETRY_AFTER};
use serde::{Deserialize, Serialize};
use std::{ops::Deref, time::Duration};

const MAX_RESET_SECONDS: u64 = 365 * 24 * 60 * 60;
const MAX_EXHAUSTION_SECONDS: u64 = 300;
const MAX_SNAPSHOT_AGE_SECONDS: i64 = 300;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct QuotaMetric {
    pub limit: Option<u64>,
    pub remaining: Option<u64>,
    pub reset_at: Option<DateTime<Utc>>,
}

impl QuotaMetric {
    fn is_empty(&self) -> bool {
        self.limit.is_none() && self.remaining.is_none() && self.reset_at.is_none()
    }

    fn merge(&mut self, newer: Self) {
        if newer.limit.is_some() {
            self.limit = newer.limit;
        }
        if newer.remaining.is_some() {
            self.remaining = newer.remaining;
        }
        if newer.reset_at.is_some() {
            self.reset_at = newer.reset_at;
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct QuotaStatus {
    /// Generic RateLimit metadata retained for compatibility and conservative routing checks.
    pub limit: Option<u64>,
    pub remaining: Option<u64>,
    pub reset_at: Option<DateTime<Utc>>,
    pub retry_after_at: Option<DateTime<Utc>>,
    /// Typed dimensions observed from documented provider response headers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requests: Option<QuotaMetric>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens: Option<QuotaMetric>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_tokens: Option<QuotaMetric>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<QuotaMetric>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<QuotaMetric>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority_input_tokens: Option<QuotaMetric>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority_output_tokens: Option<QuotaMetric>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    pub updated_at: Option<DateTime<Utc>>,
    #[serde(skip)]
    exhausted_until: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, Serialize)]
pub struct QuotaStatusView {
    #[serde(flatten)]
    status: QuotaStatus,
    pub stale: bool,
}

impl Deref for QuotaStatusView {
    type Target = QuotaStatus;

    fn deref(&self) -> &Self::Target {
        &self.status
    }
}

impl QuotaStatusView {
    pub fn provider_reset_delay(&self, now: DateTime<Utc>) -> Option<Duration> {
        if self.stale {
            return None;
        }
        self.status
            .reset_at
            .filter(|reset_at| *reset_at > now)
            .and_then(|reset_at| (reset_at - now).to_std().ok())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct StoredQuotaStatus {
    status: QuotaStatus,
    exhausted_until: Option<DateTime<Utc>>,
}

impl StoredQuotaStatus {
    pub(crate) fn from_status(status: &QuotaStatus) -> Self {
        Self {
            status: status.clone(),
            exhausted_until: status.exhausted_until,
        }
    }

    pub(crate) fn into_status(mut self) -> Option<QuotaStatus> {
        let updated_at = self.status.updated_at?;
        if self.status.is_empty()
            || self.exhausted_until.is_some_and(|expires_at| {
                updated_at
                    .checked_add_signed(ChronoDuration::seconds(MAX_EXHAUSTION_SECONDS as i64))
                    .is_none_or(|latest| expires_at > latest)
            })
        {
            return None;
        }
        self.status.exhausted_until = self.exhausted_until;
        Some(self.status)
    }
}

impl QuotaStatus {
    pub fn is_stale_at(&self, now: DateTime<Utc>) -> bool {
        self.updated_at.is_none_or(|updated_at| {
            let age = now.signed_duration_since(updated_at);
            age < ChronoDuration::zero() || age > ChronoDuration::seconds(MAX_SNAPSHOT_AGE_SECONDS)
        })
    }

    pub fn view(&self, now: DateTime<Utc>) -> QuotaStatusView {
        QuotaStatusView {
            status: self.clone(),
            stale: self.is_stale_at(now),
        }
    }

    /// Merge valid generic, OpenAI, or Anthropic rate-limit fields into the latest snapshot.
    /// Missing or malformed fields do not erase previously observed values. Vendor-specific
    /// metrics are telemetry only; routing exhaustion checks still require generic headers.
    pub fn observe_headers(&mut self, headers: &HeaderMap, now: DateTime<Utc>) -> bool {
        let limit = parse_numeric_field(headers, "ratelimit-limit");
        let remaining = parse_numeric_field(headers, "ratelimit-remaining");
        let reset = parse_numeric_field(headers, "ratelimit-reset")
            .filter(|seconds| *seconds <= MAX_RESET_SECONDS);
        let retry_after = retry_after_delay(headers);
        let mut updated = false;

        if limit.is_some() || remaining.is_some() || reset.is_some() || retry_after.is_some() {
            if let Some(limit) = limit {
                self.limit = Some(limit);
            }
            if let Some(remaining) = remaining {
                self.remaining = Some(remaining);
                let delay = if remaining == 0 {
                    if reset.is_some() || retry_after.is_some() {
                        reset
                            .unwrap_or_default()
                            .max(retry_after.map_or(0, |delay| delay.as_secs()))
                            .min(MAX_EXHAUSTION_SECONDS)
                    } else {
                        MAX_EXHAUSTION_SECONDS
                    }
                } else {
                    0
                };
                self.exhausted_until = add_seconds(now, delay);
            }
            if let Some(seconds) = reset {
                self.reset_at = add_seconds(now, seconds);
            }
            if let Some(delay) = retry_after {
                self.retry_after_at = add_seconds(now, delay.as_secs());
            }
            updated = true;
        }

        let requests = parse_vendor_metric(
            headers,
            "x-ratelimit-limit-requests",
            "x-ratelimit-remaining-requests",
            "x-ratelimit-reset-requests",
            ResetFormat::Duration,
            now,
        )
        .or_else(|| {
            parse_vendor_metric(
                headers,
                "anthropic-ratelimit-requests-limit",
                "anthropic-ratelimit-requests-remaining",
                "anthropic-ratelimit-requests-reset",
                ResetFormat::Rfc3339,
                now,
            )
        });
        let tokens = parse_vendor_metric(
            headers,
            "x-ratelimit-limit-tokens",
            "x-ratelimit-remaining-tokens",
            "x-ratelimit-reset-tokens",
            ResetFormat::Duration,
            now,
        )
        .or_else(|| {
            parse_vendor_metric(
                headers,
                "anthropic-ratelimit-tokens-limit",
                "anthropic-ratelimit-tokens-remaining",
                "anthropic-ratelimit-tokens-reset",
                ResetFormat::Rfc3339,
                now,
            )
        });
        let project_tokens = parse_vendor_metric(
            headers,
            "x-ratelimit-limit-project-tokens",
            "x-ratelimit-remaining-project-tokens",
            "x-ratelimit-reset-project-tokens",
            ResetFormat::Duration,
            now,
        );
        let input_tokens = parse_vendor_metric(
            headers,
            "anthropic-ratelimit-input-tokens-limit",
            "anthropic-ratelimit-input-tokens-remaining",
            "anthropic-ratelimit-input-tokens-reset",
            ResetFormat::Rfc3339,
            now,
        );
        let output_tokens = parse_vendor_metric(
            headers,
            "anthropic-ratelimit-output-tokens-limit",
            "anthropic-ratelimit-output-tokens-remaining",
            "anthropic-ratelimit-output-tokens-reset",
            ResetFormat::Rfc3339,
            now,
        );
        let priority_input_tokens = parse_vendor_metric(
            headers,
            "anthropic-priority-input-tokens-limit",
            "anthropic-priority-input-tokens-remaining",
            "anthropic-priority-input-tokens-reset",
            ResetFormat::Rfc3339,
            now,
        );
        let priority_output_tokens = parse_vendor_metric(
            headers,
            "anthropic-priority-output-tokens-limit",
            "anthropic-priority-output-tokens-remaining",
            "anthropic-priority-output-tokens-reset",
            ResetFormat::Rfc3339,
            now,
        );
        let workspace_id = parse_workspace_id(headers);

        if let Some(metric) = requests {
            self.requests
                .get_or_insert_with(QuotaMetric::default)
                .merge(metric);
            updated = true;
        }
        if let Some(metric) = tokens {
            self.tokens
                .get_or_insert_with(QuotaMetric::default)
                .merge(metric);
            updated = true;
        }
        for (target, newer) in [
            (&mut self.project_tokens, project_tokens),
            (&mut self.input_tokens, input_tokens),
            (&mut self.output_tokens, output_tokens),
            (&mut self.priority_input_tokens, priority_input_tokens),
            (&mut self.priority_output_tokens, priority_output_tokens),
        ] {
            if let Some(metric) = newer {
                target
                    .get_or_insert_with(QuotaMetric::default)
                    .merge(metric);
                updated = true;
            }
        }
        if let Some(workspace_id) = workspace_id {
            self.workspace_id = Some(workspace_id);
            updated = true;
        }
        if updated {
            self.updated_at = Some(now);
        }
        updated
    }

    pub fn is_empty(&self) -> bool {
        self.limit.is_none()
            && self.remaining.is_none()
            && self.reset_at.is_none()
            && self.retry_after_at.is_none()
            && self.requests.as_ref().is_none_or(QuotaMetric::is_empty)
            && self.tokens.as_ref().is_none_or(QuotaMetric::is_empty)
            && self
                .project_tokens
                .as_ref()
                .is_none_or(QuotaMetric::is_empty)
            && self.input_tokens.as_ref().is_none_or(QuotaMetric::is_empty)
            && self
                .output_tokens
                .as_ref()
                .is_none_or(QuotaMetric::is_empty)
            && self
                .priority_input_tokens
                .as_ref()
                .is_none_or(QuotaMetric::is_empty)
            && self
                .priority_output_tokens
                .as_ref()
                .is_none_or(QuotaMetric::is_empty)
            && self.workspace_id.is_none()
    }

    /// Vendor-specific dimensions are intentionally excluded: their scope may be model- or
    /// project-specific, so only generic RateLimit remaining values can gate account routing.
    pub fn exhaustion_retry_after(&self, now: DateTime<Utc>) -> Option<Duration> {
        if self.remaining != Some(0) {
            return None;
        }
        let remaining = self.exhausted_until.as_ref()?.signed_duration_since(now);
        (remaining > ChronoDuration::zero())
            .then(|| remaining.to_std().ok())
            .flatten()
    }
}

#[derive(Clone, Copy)]
enum ResetFormat {
    Duration,
    Rfc3339,
}

fn parse_vendor_metric(
    headers: &HeaderMap,
    limit_name: &'static str,
    remaining_name: &'static str,
    reset_name: &'static str,
    reset_format: ResetFormat,
    now: DateTime<Utc>,
) -> Option<QuotaMetric> {
    let metric = QuotaMetric {
        limit: parse_numeric_field(headers, limit_name),
        remaining: parse_numeric_field(headers, remaining_name),
        reset_at: headers
            .get(reset_name)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| parse_reset_at(value.trim(), reset_format, now)),
    };
    (!metric.is_empty()).then_some(metric)
}

fn parse_workspace_id(headers: &HeaderMap) -> Option<String> {
    let value = headers.get("anthropic-workspace-id")?.to_str().ok()?.trim();
    (!value.is_empty()
        && value.len() <= 128
        && value.bytes().all(|byte| (0x21..=0x7e).contains(&byte)))
    .then(|| value.to_owned())
}

fn parse_reset_at(value: &str, format: ResetFormat, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    match format {
        ResetFormat::Duration => {
            let seconds = parse_vendor_duration(value)?;
            (seconds <= MAX_RESET_SECONDS)
                .then(|| add_seconds(now, seconds))
                .flatten()
        }
        ResetFormat::Rfc3339 => {
            let reset = DateTime::parse_from_rfc3339(value)
                .ok()?
                .with_timezone(&Utc);
            let remaining = reset.signed_duration_since(now).num_seconds();
            (remaining <= MAX_RESET_SECONDS as i64).then_some(reset)
        }
    }
}

/// Parse the compact Go-style durations used by OpenAI rate-limit reset headers.
/// Values are rounded up to whole seconds so the dashboard never claims an early reset.
fn parse_vendor_duration(value: &str) -> Option<u64> {
    if value.is_empty() || value.len() > 96 || !value.is_ascii() {
        return None;
    }
    let bytes = value.as_bytes();
    let mut index = 0;
    let mut total = 0.0_f64;
    while index < bytes.len() {
        let number_start = index;
        let mut decimal_seen = false;
        while index < bytes.len()
            && (bytes[index].is_ascii_digit() || (bytes[index] == b'.' && !decimal_seen))
        {
            decimal_seen |= bytes[index] == b'.';
            index += 1;
        }
        if index == number_start {
            return None;
        }
        let amount = value[number_start..index].parse::<f64>().ok()?;
        if !amount.is_finite() || amount < 0.0 {
            return None;
        }

        let unit_start = index;
        while index < bytes.len() && bytes[index].is_ascii_alphabetic() {
            index += 1;
        }
        let multiplier = match &value[unit_start..index] {
            "h" => 3_600.0,
            "m" => 60.0,
            "s" => 1.0,
            "ms" => 0.001,
            "us" => 0.000_001,
            "ns" => 0.000_000_001,
            _ => return None,
        };
        total += amount * multiplier;
        if !total.is_finite() || total > MAX_RESET_SECONDS as f64 {
            return None;
        }
    }
    Some(total.ceil() as u64)
}

fn parse_numeric_field(headers: &HeaderMap, name: &'static str) -> Option<u64> {
    let value = headers.get(name)?.to_str().ok()?.trim();
    // RateLimit-Limit may include parameters such as `;w=60`. Comma-separated
    // multiple policies are ambiguous for a provider-neutral single snapshot.
    if value.contains(',') {
        return None;
    }
    let value = value
        .split_once(';')
        .map_or(value, |(number, _)| number)
        .trim();
    value.parse().ok()
}

pub fn retry_after_delay(headers: &HeaderMap) -> Option<Duration> {
    let value = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    let seconds = if let Ok(seconds) = value.parse::<u64>() {
        seconds
    } else if let Ok(date) = DateTime::parse_from_rfc2822(value) {
        (date.with_timezone(&Utc) - Utc::now()).num_seconds().max(1) as u64
    } else {
        return None;
    };
    Some(Duration::from_secs(seconds.clamp(1, 300)))
}

fn add_seconds(now: DateTime<Utc>, seconds: u64) -> Option<DateTime<Utc>> {
    let seconds = i64::try_from(seconds).ok()?;
    now.checked_add_signed(ChronoDuration::seconds(seconds))
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderValue;

    #[test]
    fn observes_standard_headers_and_parameterized_limit() {
        let now = DateTime::parse_from_rfc3339("2026-12-06T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let mut headers = HeaderMap::new();
        headers.insert("ratelimit-limit", HeaderValue::from_static("120;w=60"));
        headers.insert("ratelimit-remaining", HeaderValue::from_static("83"));
        headers.insert("ratelimit-reset", HeaderValue::from_static("45"));
        headers.insert(RETRY_AFTER, HeaderValue::from_static("12"));

        let mut status = QuotaStatus::default();
        assert!(status.observe_headers(&headers, now));
        assert_eq!(status.limit, Some(120));
        assert_eq!(status.remaining, Some(83));
        assert_eq!(status.reset_at, Some(now + ChronoDuration::seconds(45)));
        assert_eq!(
            status.retry_after_at,
            Some(now + ChronoDuration::seconds(12))
        );
        assert_eq!(status.updated_at, Some(now));
    }

    #[test]
    fn observes_openai_request_and_token_rate_limits() {
        let now = DateTime::parse_from_rfc3339("2026-12-06T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let mut headers = HeaderMap::new();
        headers.insert("x-ratelimit-limit-requests", HeaderValue::from_static("60"));
        headers.insert(
            "x-ratelimit-remaining-requests",
            HeaderValue::from_static("59"),
        );
        headers.insert("x-ratelimit-reset-requests", HeaderValue::from_static("1s"));
        headers.insert(
            "x-ratelimit-limit-tokens",
            HeaderValue::from_static("150000"),
        );
        headers.insert(
            "x-ratelimit-remaining-tokens",
            HeaderValue::from_static("149984"),
        );
        headers.insert("x-ratelimit-reset-tokens", HeaderValue::from_static("6m0s"));

        let mut status = QuotaStatus::default();
        assert!(status.observe_headers(&headers, now));
        let requests = status.requests.unwrap();
        assert_eq!(requests.limit, Some(60));
        assert_eq!(requests.remaining, Some(59));
        assert_eq!(requests.reset_at, Some(now + ChronoDuration::seconds(1)));
        let tokens = status.tokens.unwrap();
        assert_eq!(tokens.limit, Some(150_000));
        assert_eq!(tokens.remaining, Some(149_984));
        assert_eq!(tokens.reset_at, Some(now + ChronoDuration::seconds(360)));
        assert_eq!(status.updated_at, Some(now));
    }

    #[test]
    fn observes_anthropic_request_and_token_limits_with_rfc3339_resets() {
        let now = DateTime::parse_from_rfc3339("2026-12-06T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let mut headers = HeaderMap::new();
        headers.insert(
            "anthropic-ratelimit-requests-limit",
            HeaderValue::from_static("1000"),
        );
        headers.insert(
            "anthropic-ratelimit-requests-remaining",
            HeaderValue::from_static("0"),
        );
        headers.insert(
            "anthropic-ratelimit-requests-reset",
            HeaderValue::from_static("2026-12-06T10:05:00Z"),
        );
        headers.insert(
            "anthropic-ratelimit-tokens-limit",
            HeaderValue::from_static("40000"),
        );
        headers.insert(
            "anthropic-ratelimit-tokens-remaining",
            HeaderValue::from_static("12000"),
        );
        headers.insert(
            "anthropic-ratelimit-tokens-reset",
            HeaderValue::from_static("2026-12-06T10:02:00Z"),
        );

        let mut status = QuotaStatus::default();
        assert!(status.observe_headers(&headers, now));
        assert_eq!(status.requests.as_ref().unwrap().limit, Some(1_000));
        assert_eq!(status.requests.as_ref().unwrap().remaining, Some(0));
        assert_eq!(
            status.requests.as_ref().unwrap().reset_at,
            Some(now + ChronoDuration::minutes(5))
        );
        assert_eq!(status.tokens.as_ref().unwrap().limit, Some(40_000));
        assert_eq!(status.tokens.as_ref().unwrap().remaining, Some(12_000));
        assert_eq!(
            status.tokens.as_ref().unwrap().reset_at,
            Some(now + ChronoDuration::minutes(2))
        );
        assert_eq!(status.exhaustion_retry_after(now), None);
    }

    #[test]
    fn observes_project_input_output_and_priority_quota_scopes() {
        let now = DateTime::parse_from_rfc3339("2026-12-06T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-ratelimit-limit-project-tokens",
            HeaderValue::from_static("60000"),
        );
        headers.insert(
            "x-ratelimit-remaining-project-tokens",
            HeaderValue::from_static("57000"),
        );
        headers.insert(
            "x-ratelimit-reset-project-tokens",
            HeaderValue::from_static("3s"),
        );
        headers.insert(
            "anthropic-ratelimit-input-tokens-limit",
            HeaderValue::from_static("40000"),
        );
        headers.insert(
            "anthropic-ratelimit-input-tokens-remaining",
            HeaderValue::from_static("12000"),
        );
        headers.insert(
            "anthropic-ratelimit-input-tokens-reset",
            HeaderValue::from_static("2026-12-06T10:02:00Z"),
        );
        headers.insert(
            "anthropic-ratelimit-output-tokens-limit",
            HeaderValue::from_static("8000"),
        );
        headers.insert(
            "anthropic-ratelimit-output-tokens-remaining",
            HeaderValue::from_static("3000"),
        );
        headers.insert(
            "anthropic-ratelimit-output-tokens-reset",
            HeaderValue::from_static("2026-12-06T10:03:00Z"),
        );
        headers.insert(
            "anthropic-priority-input-tokens-limit",
            HeaderValue::from_static("20000"),
        );
        headers.insert(
            "anthropic-priority-input-tokens-remaining",
            HeaderValue::from_static("19000"),
        );
        headers.insert(
            "anthropic-priority-input-tokens-reset",
            HeaderValue::from_static("2026-12-06T10:01:00Z"),
        );
        headers.insert(
            "anthropic-priority-output-tokens-remaining",
            HeaderValue::from_static("750"),
        );
        headers.insert(
            "anthropic-priority-output-tokens-reset",
            HeaderValue::from_static("2026-12-06T10:04:00Z"),
        );
        headers.insert(
            "anthropic-workspace-id",
            HeaderValue::from_static("workspace-test-123"),
        );

        let mut status = QuotaStatus::default();
        assert!(status.observe_headers(&headers, now));
        let project = status.project_tokens.as_ref().unwrap();
        assert_eq!(project.limit, Some(60_000));
        assert_eq!(project.remaining, Some(57_000));
        assert_eq!(project.reset_at, Some(now + ChronoDuration::seconds(3)));
        let input = status.input_tokens.as_ref().unwrap();
        assert_eq!(input.remaining, Some(12_000));
        assert_eq!(input.reset_at, Some(now + ChronoDuration::minutes(2)));
        let output = status.output_tokens.as_ref().unwrap();
        assert_eq!(output.limit, Some(8_000));
        assert_eq!(output.reset_at, Some(now + ChronoDuration::minutes(3)));
        let priority_input = status.priority_input_tokens.as_ref().unwrap();
        assert_eq!(priority_input.remaining, Some(19_000));
        assert_eq!(
            priority_input.reset_at,
            Some(now + ChronoDuration::minutes(1))
        );
        let priority_output = status.priority_output_tokens.as_ref().unwrap();
        assert_eq!(priority_output.remaining, Some(750));
        assert_eq!(
            priority_output.reset_at,
            Some(now + ChronoDuration::minutes(4))
        );
        assert_eq!(status.workspace_id.as_deref(), Some("workspace-test-123"));
    }

    #[test]
    fn malformed_scoped_headers_do_not_erase_prior_values_or_accept_bad_workspace_ids() {
        let now = Utc::now();
        let mut valid = HeaderMap::new();
        valid.insert(
            "x-ratelimit-remaining-project-tokens",
            HeaderValue::from_static("500"),
        );
        valid.insert(
            "anthropic-workspace-id",
            HeaderValue::from_static("workspace-valid"),
        );
        let mut status = QuotaStatus::default();
        assert!(status.observe_headers(&valid, now));
        let previous_update = status.updated_at;

        let mut malformed = HeaderMap::new();
        malformed.insert(
            "x-ratelimit-remaining-project-tokens",
            HeaderValue::from_static("0, 1"),
        );
        malformed.insert(
            "anthropic-ratelimit-input-tokens-remaining",
            HeaderValue::from_static("invalid"),
        );
        malformed.insert(
            "anthropic-workspace-id",
            HeaderValue::from_static("workspace bad"),
        );
        assert!(!status.observe_headers(&malformed, now + ChronoDuration::seconds(5)));
        assert_eq!(status.project_tokens.as_ref().unwrap().remaining, Some(500));
        assert_eq!(status.workspace_id.as_deref(), Some("workspace-valid"));
        assert_eq!(status.updated_at, previous_update);
    }

    #[test]
    fn older_persisted_quota_snapshots_deserialize_without_new_fields() {
        let status: QuotaStatus = serde_json::from_str(
            r#"{"limit":10,"remaining":5,"updated_at":"2026-12-06T10:00:00Z"}"#,
        )
        .unwrap();
        assert_eq!(status.remaining, Some(5));
        assert!(status.project_tokens.is_none());
        assert!(status.input_tokens.is_none());
        assert!(status.workspace_id.is_none());
    }

    #[test]
    fn malformed_vendor_headers_do_not_erase_valid_metrics_or_create_snapshots() {
        let now = DateTime::parse_from_rfc3339("2026-12-06T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let mut valid = HeaderMap::new();
        valid.insert(
            "x-ratelimit-remaining-requests",
            HeaderValue::from_static("8"),
        );
        valid.insert("x-ratelimit-reset-requests", HeaderValue::from_static("2m"));
        let mut status = QuotaStatus::default();
        assert!(status.observe_headers(&valid, now));
        let prior_updated = status.updated_at;

        let mut malformed = HeaderMap::new();
        malformed.insert(
            "x-ratelimit-remaining-requests",
            HeaderValue::from_static("0, 1"),
        );
        malformed.insert(
            "x-ratelimit-reset-requests",
            HeaderValue::from_static("999999999999h"),
        );
        assert!(!status.observe_headers(&malformed, now + ChronoDuration::seconds(5)));
        assert_eq!(status.requests.as_ref().unwrap().remaining, Some(8));
        assert_eq!(
            status.requests.as_ref().unwrap().reset_at,
            Some(now + ChronoDuration::minutes(2))
        );
        assert_eq!(status.updated_at, prior_updated);

        let mut empty = QuotaStatus::default();
        assert!(!empty.observe_headers(&malformed, now));
        assert!(empty.is_empty());
    }

    #[test]
    fn vendor_duration_parser_rounds_up_and_rejects_ambiguous_values() {
        assert_eq!(parse_vendor_duration("6m0s"), Some(360));
        assert_eq!(parse_vendor_duration("1.2s"), Some(2));
        assert_eq!(parse_vendor_duration("0.1s"), Some(1));
        assert_eq!(parse_vendor_duration("0h0m0s"), Some(0));
        assert_eq!(parse_vendor_duration("1s, 2s"), None);
        assert_eq!(parse_vendor_duration("yesterday"), None);
        assert_eq!(parse_vendor_duration("999999999h"), None);
    }

    #[test]
    fn malformed_ambiguous_and_absent_generic_headers_are_ignored() {
        let now = Utc::now();
        let mut headers = HeaderMap::new();
        headers.insert(
            "ratelimit-limit",
            HeaderValue::from_static("10;w=60, 20;w=120"),
        );
        headers.insert("ratelimit-remaining", HeaderValue::from_static("4, 8"));
        headers.insert(
            "ratelimit-reset",
            HeaderValue::from_static("999999999999999999999999"),
        );
        headers.insert(RETRY_AFTER, HeaderValue::from_static("tomorrow"));

        let mut status = QuotaStatus::default();
        assert!(!status.observe_headers(&headers, now));
        assert!(status.is_empty());

        let absent = HeaderMap::new();
        assert!(!status.observe_headers(&absent, now));
        assert!(status.updated_at.is_none());
    }

    #[test]
    fn malformed_partial_update_preserves_last_valid_snapshot() {
        let now = Utc::now();
        let mut valid = HeaderMap::new();
        valid.insert("ratelimit-limit", HeaderValue::from_static("100"));
        valid.insert("ratelimit-remaining", HeaderValue::from_static("42"));

        let mut status = QuotaStatus::default();
        assert!(status.observe_headers(&valid, now));

        let mut malformed = HeaderMap::new();
        malformed.insert("ratelimit-limit", HeaderValue::from_static("broken"));
        malformed.insert("ratelimit-remaining", HeaderValue::from_static(""));
        assert!(!status.observe_headers(&malformed, now + ChronoDuration::seconds(5)));
        assert_eq!(status.limit, Some(100));
        assert_eq!(status.remaining, Some(42));
        assert_eq!(status.updated_at, Some(now));
    }

    #[test]
    fn retry_after_accepts_http_dates_and_caps_long_delays() {
        let mut headers = HeaderMap::new();
        headers.insert(RETRY_AFTER, HeaderValue::from_static("900"));
        assert_eq!(retry_after_delay(&headers), Some(Duration::from_secs(300)));
        headers.insert(
            RETRY_AFTER,
            HeaderValue::from_static("Sun, 06 Nov 1994 08:49:37 GMT"),
        );
        assert_eq!(retry_after_delay(&headers), Some(Duration::from_secs(1)));
    }

    #[test]
    fn provider_reset_delay_uses_generic_rate_limit_reset_only() {
        let now = DateTime::parse_from_rfc3339("2026-12-06T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let mut status = QuotaStatus {
            reset_at: Some(now + ChronoDuration::minutes(20)),
            retry_after_at: Some(now + ChronoDuration::seconds(30)),
            updated_at: Some(now),
            ..QuotaStatus::default()
        };
        status.requests = Some(QuotaMetric {
            reset_at: Some(now + ChronoDuration::minutes(2)),
            ..QuotaMetric::default()
        });

        assert_eq!(
            status.view(now).provider_reset_delay(now),
            Some(Duration::from_secs(20 * 60))
        );

        assert_eq!(
            status
                .view(now + ChronoDuration::seconds(301))
                .provider_reset_delay(now + ChronoDuration::seconds(301)),
            None
        );
        status.reset_at = None;
        assert_eq!(status.view(now).provider_reset_delay(now), None);
    }

    #[test]
    fn exhausted_quota_uses_reset_and_expires_at_its_deadline() {
        let now = DateTime::parse_from_rfc3339("2026-12-06T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let mut headers = HeaderMap::new();
        headers.insert("ratelimit-remaining", HeaderValue::from_static("0"));
        headers.insert("ratelimit-reset", HeaderValue::from_static("45"));

        let mut status = QuotaStatus::default();
        assert!(status.observe_headers(&headers, now));
        assert_eq!(
            status.exhaustion_retry_after(now),
            Some(Duration::from_secs(45))
        );
        assert_eq!(
            status.exhaustion_retry_after(now + ChronoDuration::seconds(45)),
            None
        );
    }

    #[test]
    fn exhausted_quota_without_reset_expires_after_five_minutes_and_positive_remaining_clears_it() {
        let now = Utc::now();
        let mut headers = HeaderMap::new();
        headers.insert("ratelimit-remaining", HeaderValue::from_static("0"));

        let mut status = QuotaStatus::default();
        assert!(status.observe_headers(&headers, now));
        assert_eq!(
            status.exhaustion_retry_after(now),
            Some(Duration::from_secs(MAX_EXHAUSTION_SECONDS))
        );
        assert_eq!(
            status.exhaustion_retry_after(now + ChronoDuration::seconds(301)),
            None
        );

        headers.insert("ratelimit-remaining", HeaderValue::from_static("3"));
        assert!(status.observe_headers(&headers, now + ChronoDuration::seconds(1)));
        assert_eq!(
            status.exhaustion_retry_after(now + ChronoDuration::seconds(1)),
            None
        );
    }

    #[test]
    fn exhausted_quota_wait_is_capped_even_when_reset_is_long() {
        let now = Utc::now();
        let mut headers = HeaderMap::new();
        headers.insert("ratelimit-remaining", HeaderValue::from_static("0"));
        headers.insert("ratelimit-reset", HeaderValue::from_static("3600"));

        let mut status = QuotaStatus::default();
        assert!(status.observe_headers(&headers, now));
        assert_eq!(
            status.exhaustion_retry_after(now),
            Some(Duration::from_secs(MAX_EXHAUSTION_SECONDS))
        );
    }
}
