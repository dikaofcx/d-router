//! Provider-neutral search primitives for native/Axum integrations.
//!
//! This module deliberately performs no I/O. DNS resolution and HTTP fetching remain
//! the caller's responsibility; [`safe_fetch_url`] only rejects unsafe URLs that can
//! be identified without resolving a hostname.

use serde::{Deserialize, Serialize};
use std::{
    fmt,
    net::{IpAddr, Ipv6Addr},
};
use url::{Host, Url};

pub const MAX_QUERY_CHARS: usize = 500;
pub const MAX_PAGE: u32 = 100;
pub const MAX_RESULTS: usize = 100;
pub const MAX_HTML_CHARS: usize = 200_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchError {
    EmptyQuery,
    QueryTooLong { max: usize },
    QueryContainsControlCharacter,
    InvalidEnum { field: &'static str, value: String },
    OutOfRange { field: &'static str },
    InvalidDomain(String),
    InvalidUrl(String),
    UnsafeUrl(String),
    InvalidLimit,
    UnsupportedOffset,
}

impl fmt::Display for SearchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyQuery => write!(f, "query must not be empty"),
            Self::QueryTooLong { max } => write!(f, "query exceeds {max} characters"),
            Self::QueryContainsControlCharacter => write!(f, "query contains a control character"),
            Self::InvalidEnum { field, value } => write!(f, "invalid {field}: {value}"),
            Self::OutOfRange { field } => write!(f, "{field} is out of range"),
            Self::InvalidDomain(d) => write!(f, "invalid domain: {d}"),
            Self::InvalidUrl(u) => write!(f, "invalid URL: {u}"),
            Self::UnsafeUrl(u) => write!(f, "unsafe URL: {u}"),
            Self::InvalidLimit => write!(f, "limit must be between 1 and 100"),
            Self::UnsupportedOffset => {
                write!(f, "offset is not supported; use page pagination instead")
            }
        }
    }
}
impl std::error::Error for SearchError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SearchType {
    #[default]
    Web,
    News,
    Images,
}

impl SearchType {
    pub fn parse(value: &str) -> Result<Self, SearchError> {
        match value.trim().to_ascii_lowercase().as_str() {
            "web" => Ok(Self::Web),
            "news" => Ok(Self::News),
            "images" | "image" => Ok(Self::Images),
            _ => Err(SearchError::InvalidEnum {
                field: "type",
                value: value.to_owned(),
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TimeRange {
    #[default]
    Any,
    Day,
    Week,
    Month,
    Year,
}

impl TimeRange {
    pub fn parse(value: &str) -> Result<Self, SearchError> {
        match value.trim().to_ascii_lowercase().as_str() {
            "any" | "" => Ok(Self::Any),
            "day" | "d" => Ok(Self::Day),
            "week" | "w" => Ok(Self::Week),
            "month" | "m" => Ok(Self::Month),
            "year" | "y" => Ok(Self::Year),
            _ => Err(SearchError::InvalidEnum {
                field: "time_range",
                value: value.to_owned(),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchRequest {
    pub query: String,
    #[serde(rename = "type", default)]
    pub search_type: SearchType,
    #[serde(default)]
    pub time_range: TimeRange,
    #[serde(default = "default_page")]
    pub page: u32,
    #[serde(default)]
    pub offset: u32,
    #[serde(default)]
    pub domains: Vec<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}
fn default_page() -> u32 {
    1
}

impl SearchRequest {
    pub fn validate(mut self) -> Result<Self, SearchError> {
        if self.query.chars().any(|c| c.is_control()) {
            return Err(SearchError::QueryContainsControlCharacter);
        }
        self.query = self.query.trim().to_owned();
        if self.query.is_empty() {
            return Err(SearchError::EmptyQuery);
        }
        if self.query.chars().count() > MAX_QUERY_CHARS {
            return Err(SearchError::QueryTooLong {
                max: MAX_QUERY_CHARS,
            });
        }
        if self.page == 0 || self.page > MAX_PAGE {
            return Err(SearchError::OutOfRange { field: "page" });
        }
        if self.offset != 0 {
            return Err(SearchError::UnsupportedOffset);
        }
        if let Some(limit) = self.limit
            && !(1..=MAX_RESULTS).contains(&limit)
        {
            return Err(SearchError::InvalidLimit);
        }
        self.domains = parse_domain_filters(&self.domains)?.all_domains();
        Ok(self)
    }

    /// Adds validated domain operators for the SearXNG backend. Results are still
    /// checked locally because individual engines may not implement these operators.
    pub fn backend_query(&self) -> Result<String, SearchError> {
        let filters = parse_domain_filters(&self.domains)?;
        let mut query = self.query.clone();
        if !filters.include.is_empty() {
            let sites = filters
                .include
                .iter()
                .map(|domain| format!("site:{domain}"))
                .collect::<Vec<_>>()
                .join(" OR ");
            query.push_str(&format!(" ({sites})"));
        }
        for domain in filters.exclude {
            query.push_str(&format!(" -site:{domain}"));
        }
        Ok(query)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DomainFilters {
    pub include: Vec<String>,
    pub exclude: Vec<String>,
}
impl DomainFilters {
    pub fn all_domains(&self) -> Vec<String> {
        self.include
            .iter()
            .cloned()
            .chain(self.exclude.iter().map(|domain| format!("-{domain}")))
            .collect()
    }
    pub fn matches(&self, host: &str) -> bool {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        if self
            .exclude
            .iter()
            .any(|d| host == *d || host.ends_with(&format!(".{d}")))
        {
            return false;
        }
        self.include.is_empty()
            || self
                .include
                .iter()
                .any(|d| host == *d || host.ends_with(&format!(".{d}")))
    }
}

/// Parses entries such as `example.com`, `+example.org`, `-ads.example.org`,
/// and comma-separated equivalents. A leading minus means exclusion.
pub fn parse_domain_filters(values: &[String]) -> Result<DomainFilters, SearchError> {
    let mut out = DomainFilters::default();
    for raw in values.iter().flat_map(|v| v.split(',')) {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let (exclude, domain) = match raw.as_bytes()[0] {
            b'-' => (true, &raw[1..]),
            b'+' => (false, &raw[1..]),
            _ => (false, raw),
        };
        let domain = normalize_domain(domain)?;
        let target = if exclude {
            &mut out.exclude
        } else {
            &mut out.include
        };
        if !target.contains(&domain) {
            target.push(domain);
        }
    }
    Ok(out)
}

pub fn normalize_domain(value: &str) -> Result<String, SearchError> {
    let mut value = value.trim().trim_end_matches('.').to_ascii_lowercase();
    if let Some(rest) = value.strip_prefix("*.") {
        value = rest.to_owned();
    }
    if value.is_empty()
        || value.len() > 253
        || value.contains('/')
        || value.contains(':')
        || value.contains('@')
        || value.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(SearchError::InvalidDomain(value));
    }
    for label in value.split('.') {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(SearchError::InvalidDomain(value));
        }
    }
    Ok(value)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct NormalizedResult {
    pub title: String,
    pub url: String,
    pub snippet: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    pub score: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct NormalizedResponse {
    pub results: Vec<NormalizedResult>,
    pub total: usize,
    pub truncated: bool,
}

pub fn normalize_results<I>(results: I, limit: usize) -> Result<NormalizedResponse, SearchError>
where
    I: IntoIterator<Item = NormalizedResult>,
{
    if !(1..=MAX_RESULTS).contains(&limit) {
        return Err(SearchError::InvalidLimit);
    }
    let mut out = Vec::with_capacity(limit);
    let mut seen = std::collections::HashSet::new();
    let mut total = 0;
    for mut item in results {
        let url = safe_fetch_url(&item.url)?.to_string();
        if !seen.insert(url.clone()) {
            continue;
        }
        total += 1;
        item.url = url;
        item.score = if item.score.is_finite() {
            item.score.clamp(0.0, 1.0)
        } else {
            0.0
        };
        item.title = truncate_chars(&item.title, 500).text;
        item.snippet = truncate_chars(&item.snippet, 2_000).text;
        if let Some(content) = item.content.take() {
            item.content = Some(truncate_chars(&content, MAX_HTML_CHARS).text);
        }
        if out.len() < limit {
            out.push(item);
        }
    }
    Ok(NormalizedResponse {
        truncated: total > limit,
        results: out,
        total,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TruncatedText {
    pub text: String,
    pub truncated: bool,
    pub original_chars: usize,
    pub max_chars: usize,
}

pub fn truncate_chars(text: &str, max_chars: usize) -> TruncatedText {
    let original_chars = text.chars().count();
    let text = text.chars().take(max_chars).collect::<String>();
    TruncatedText {
        truncated: original_chars > max_chars,
        text,
        original_chars,
        max_chars,
    }
}

/// Converts basic HTML to normalized text. It is intentionally not a browser/parser:
/// scripts, styles, comments, and tags are discarded, and only a bounded entity set is decoded.
pub fn html_to_text(html: &str, max_chars: usize) -> TruncatedText {
    let mut text = String::new();
    let mut i = 0;
    let bytes = html.as_bytes();
    let mut hidden = false;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"<!--") {
            if let Some(end) = html[i + 4..].find("-->") {
                i += 4 + end + 3;
            } else {
                break;
            }
            continue;
        }
        if bytes[i] == b'<'
            && let Some(end) = html[i + 1..].find('>')
        {
            let tag = html[i + 1..i + 1 + end].trim().to_ascii_lowercase();
            let closing = tag.starts_with('/');
            let name = tag
                .trim_start_matches('/')
                .split_whitespace()
                .next()
                .unwrap_or("");
            if name == "script" || name == "style" {
                hidden = !closing;
            } else if !hidden
                && matches!(name, "br" | "p" | "div" | "li" | "h1" | "h2" | "h3" | "tr")
            {
                text.push('\n');
            }
            i += end + 2;
            continue;
        }
        if hidden {
            i += html[i..].chars().next().map_or(1, char::len_utf8);
            continue;
        }
        if bytes[i] == b'&'
            && let Some(end) = html[i + 1..].find(';').filter(|e| *e <= 12)
        {
            let entity = &html[i + 1..i + 1 + end];
            if let Some(c) = decode_entity(entity) {
                text.push(c);
                i += end + 2;
                continue;
            }
        }
        if let Some(ch) = html[i..].chars().next() {
            text.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_chars(&collapsed, max_chars)
}

fn decode_entity(entity: &str) -> Option<char> {
    match entity {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" | "#39" => Some('\''),
        "nbsp" => Some(' '),
        "#x27" | "#X27" => Some('\''),
        "#x2f" | "#X2F" => Some('/'),
        _ => None,
    }
}

pub fn safe_fetch_url(value: &str) -> Result<Url, SearchError> {
    let url = Url::parse(value).map_err(|_| SearchError::InvalidUrl(value.to_owned()))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.username() != ""
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(SearchError::UnsafeUrl(value.to_owned()));
    }
    let host = url
        .host_str()
        .ok_or_else(|| SearchError::InvalidUrl(value.to_owned()))?;
    if host.eq_ignore_ascii_case("localhost")
        || host.to_ascii_lowercase().ends_with(".localhost")
        || host.to_ascii_lowercase().ends_with(".local")
    {
        return Err(SearchError::UnsafeUrl(value.to_owned()));
    }
    match url.host() {
        Some(Host::Ipv4(ip)) if !is_public_ip(IpAddr::V4(ip)) => {
            return Err(SearchError::UnsafeUrl(value.to_owned()));
        }
        Some(Host::Ipv6(ip)) if !is_public_ip(IpAddr::V6(ip)) => {
            return Err(SearchError::UnsafeUrl(value.to_owned()));
        }
        _ => {}
    }
    Ok(url)
}

fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            !(v.is_private()
                || v.is_loopback()
                || v.is_link_local()
                || v.is_unspecified()
                || v.is_broadcast()
                || v.is_multicast()
                || v.octets()[0] == 0)
        }
        IpAddr::V6(v) => {
            !(v.is_loopback()
                || v.is_unspecified()
                || v.is_multicast()
                || is_ipv6_unique_local(v)
                || is_ipv6_link_local(v)
                || v.to_ipv4().is_some_and(|v4| !is_public_ip(IpAddr::V4(v4))))
        }
    }
}
fn is_ipv6_unique_local(v: Ipv6Addr) -> bool {
    (v.segments()[0] & 0xfe00) == 0xfc00
}
fn is_ipv6_link_local(v: Ipv6Addr) -> bool {
    (v.segments()[0] & 0xffc0) == 0xfe80
}

#[cfg(test)]
mod tests {
    use super::*;
    fn result(url: &str, score: f32) -> NormalizedResult {
        NormalizedResult {
            title: "t".into(),
            url: url.into(),
            snippet: "s".into(),
            content: None,
            score,
        }
    }

    #[test]
    fn request_boundaries_and_controls() {
        let ok = SearchRequest {
            query: "  café  ".into(),
            search_type: SearchType::Web,
            time_range: TimeRange::Any,
            page: 1,
            offset: 0,
            domains: vec![],
            limit: Some(1),
        }
        .validate()
        .unwrap();
        assert_eq!(ok.query, "café");
        let bad = SearchRequest {
            query: "a\n".into(),
            search_type: SearchType::Web,
            time_range: TimeRange::Any,
            page: 1,
            offset: 0,
            domains: vec![],
            limit: None,
        }
        .validate();
        assert_eq!(bad, Err(SearchError::QueryContainsControlCharacter));
        assert!(SearchType::parse("bogus").is_err());
        assert!(TimeRange::parse("week").is_ok());
    }
    #[test]
    fn unsupported_offset_is_rejected_instead_of_ignored() {
        let request = SearchRequest {
            query: "rust".into(),
            search_type: SearchType::Web,
            time_range: TimeRange::Any,
            page: 1,
            offset: 1,
            domains: vec![],
            limit: Some(10),
        };
        assert_eq!(request.validate(), Err(SearchError::UnsupportedOffset));
    }
    #[test]
    fn backend_query_includes_validated_domain_filters() {
        let request = SearchRequest {
            query: "rust".into(),
            search_type: SearchType::Web,
            time_range: TimeRange::Any,
            page: 1,
            offset: 0,
            domains: vec!["example.com".into(), "-ads.example.com".into()],
            limit: None,
        }
        .validate()
        .unwrap();
        assert_eq!(
            request.backend_query().unwrap(),
            "rust (site:example.com) -site:ads.example.com"
        );
    }
    #[test]
    fn unicode_truncation_is_safe() {
        let x = truncate_chars("é🦀abc", 2);
        assert_eq!(x.text, "é🦀");
        assert!(x.truncated);
        assert_eq!(x.original_chars, 5);
    }
    #[test]
    fn domains_filter_and_boundary() {
        let f = parse_domain_filters(&[" example.com, -ads.example.com".into()]).unwrap();
        assert!(f.matches("www.example.com"));
        assert!(!f.matches("ads.example.com"));
        assert!(!f.matches("notexample.com"));
    }
    #[test]
    fn malformed_domains_rejected() {
        assert!(normalize_domain("https://example.com/x").is_err());
        assert!(normalize_domain("-bad.com").is_err());
    }
    #[test]
    fn urls_reject_ssrf_and_fragments() {
        assert!(safe_fetch_url("http://127.0.0.1/").is_err());
        assert!(safe_fetch_url("http://[::1]/").is_err());
        assert!(safe_fetch_url("https://user:pass@example.com/").is_err());
        assert!(safe_fetch_url("https://example.com/#x").is_err());
        assert!(safe_fetch_url("https://example.com/").is_ok());
    }
    #[test]
    fn html_strips_scripts_comments_and_xss() {
        let t = html_to_text(
            "<p>Hello &amp; world</p><!-- no --><script>alert(1)</script><style>x{}</style><b>&lt;safe&gt;</b>",
            100,
        );
        assert_eq!(t.text, "Hello & world <safe>");
        assert!(!t.text.contains("alert"));
    }
    #[test]
    fn result_dedup_clamp_and_limit() {
        let r = normalize_results(
            vec![
                result("https://example.com/a", 4.0),
                result("https://example.com/a", 0.2),
                result("https://example.com/b", f32::NAN),
            ],
            1,
        )
        .unwrap();
        assert_eq!(r.results.len(), 1);
        assert_eq!(r.total, 2);
        assert!(r.truncated);
        assert_eq!(r.results[0].score, 1.0);
    }
    #[test]
    fn entity_bound_is_safe() {
        let t = html_to_text("&unknown; &#x27; &#x2f;", 100);
        assert_eq!(t.text, "&unknown; ' /");
    }
}
