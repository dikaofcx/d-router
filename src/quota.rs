use chrono::{DateTime, Duration as ChronoDuration, Utc};
use reqwest::header::{HeaderMap, RETRY_AFTER};
use serde::Serialize;
use std::time::Duration;

const MAX_RESET_SECONDS: u64 = 365 * 24 * 60 * 60;
const MAX_EXHAUSTION_SECONDS: u64 = 300;

#[derive(Clone, Debug, Default, Serialize)]
pub struct QuotaStatus {
    pub limit: Option<u64>,
    pub remaining: Option<u64>,
    pub reset_at: Option<DateTime<Utc>>,
    pub retry_after_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing)]
    exhausted_until: Option<DateTime<Utc>>,
}

impl QuotaStatus {
    /// Merge valid generic rate-limit fields into this provider's latest snapshot.
    /// Missing or malformed fields do not erase previously observed values.
    pub fn observe_headers(&mut self, headers: &HeaderMap, now: DateTime<Utc>) -> bool {
        let limit = parse_numeric_field(headers, "ratelimit-limit");
        let remaining = parse_numeric_field(headers, "ratelimit-remaining");
        let reset = parse_numeric_field(headers, "ratelimit-reset")
            .filter(|seconds| *seconds <= MAX_RESET_SECONDS);
        let retry_after = retry_after_delay(headers);

        if limit.is_none() && remaining.is_none() && reset.is_none() && retry_after.is_none() {
            return false;
        }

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
        self.updated_at = Some(now);
        true
    }

    pub fn is_empty(&self) -> bool {
        self.limit.is_none()
            && self.remaining.is_none()
            && self.reset_at.is_none()
            && self.retry_after_at.is_none()
    }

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
    fn malformed_ambiguous_and_absent_headers_are_ignored() {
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
