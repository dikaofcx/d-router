//! Typed, conservative provider/model capability catalog for native integrations.
//!
//! This module is intentionally independent of the application's existing config types.
//! A caller can expose it later with `mod native_catalog;` without changing those types.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;
use url::{Host, Url};

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceKind {
    Chat,
    Embeddings,
    Image,
    AudioInput,
    AudioOutput,
    Video,
    Search,
    Fetch,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireFormat {
    OpenAiCompatible,
    AnthropicMessages,
    Gemini,
    Json,
    Sse,
    Multipart,
    Binary,
    WebSocket,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Modality {
    Text,
    Image,
    Audio,
    Video,
    Embedding,
    Web,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Limits {
    pub context_tokens: Option<u32>,
    pub max_output_tokens: Option<u32>,
    pub max_input_bytes: Option<u64>,
    pub max_batch_items: Option<u32>,
}

impl Limits {
    pub const fn none() -> Self {
        Self {
            context_tokens: None,
            max_output_tokens: None,
            max_input_bytes: None,
            max_batch_items: None,
        }
    }

    pub fn min_with(&self, other: &Self) -> Self {
        Self {
            context_tokens: min_opt(self.context_tokens, other.context_tokens),
            max_output_tokens: min_opt(self.max_output_tokens, other.max_output_tokens),
            max_input_bytes: min_opt(self.max_input_bytes, other.max_input_bytes),
            max_batch_items: min_opt(self.max_batch_items, other.max_batch_items),
        }
    }
}

fn min_opt<T: Ord + Copy>(left: Option<T>, right: Option<T>) -> Option<T> {
    match (left, right) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, None) => a,
        (None, b) => b,
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Provenance {
    pub source: String,
    pub version: Option<String>,
    pub note: Option<String>,
}

impl Provenance {
    pub fn new(source: impl Into<String>) -> Self {
        Self {
            source: source.into(),
            version: None,
            note: None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Capability {
    pub service: ServiceKind,
    pub wire_formats: BTreeSet<WireFormat>,
    pub modalities: BTreeSet<Modality>,
    pub limits: Limits,
    pub tools: bool,
    pub reasoning: bool,
    pub provenance: Provenance,
}

impl Capability {
    pub fn new(service: ServiceKind, provenance: Provenance) -> Self {
        Self {
            service,
            wire_formats: BTreeSet::new(),
            modalities: BTreeSet::new(),
            limits: Limits::none(),
            tools: false,
            reasoning: false,
            provenance,
        }
    }

    /// Applies restrictions only. It cannot add a format, modality, tool, or limit.
    pub fn constrain_by(&mut self, restriction: &Capability) {
        self.wire_formats
            .retain(|x| restriction.wire_formats.contains(x));
        self.modalities
            .retain(|x| restriction.modalities.contains(x));
        self.limits = self.limits.min_with(&restriction.limits);
        self.tools &= restriction.tools;
        self.reasoning &= restriction.reasoning;
    }

    pub fn supports(
        &self,
        service: &ServiceKind,
        format: &WireFormat,
        modality: &Modality,
    ) -> bool {
        &self.service == service
            && self.wire_formats.contains(format)
            && self.modalities.contains(modality)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ModelDescriptor {
    pub id: String,
    pub aliases: BTreeSet<String>,
    pub capability: Capability,
}

impl ModelDescriptor {
    pub fn new(id: impl Into<String>, capability: Capability) -> Result<Self, CatalogError> {
        let id = id.into();
        validate_identifier(&id)?;
        Ok(Self {
            id,
            aliases: BTreeSet::new(),
            capability,
        })
    }

    pub fn alias(mut self, alias: impl Into<String>) -> Result<Self, CatalogError> {
        let alias = alias.into();
        validate_identifier(&alias)?;
        self.aliases.insert(alias);
        Ok(self)
    }

    pub fn matches(&self, model: &str) -> bool {
        self.id == model || self.aliases.contains(model)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ProviderDescriptor {
    pub id: String,
    pub aliases: BTreeSet<String>,
    pub models: Vec<ModelDescriptor>,
    pub endpoint: EndpointDescriptor,
    pub auth: AuthDescriptor,
}

impl ProviderDescriptor {
    pub fn new(
        id: impl Into<String>,
        endpoint: EndpointDescriptor,
        auth: AuthDescriptor,
    ) -> Result<Self, CatalogError> {
        let id = id.into();
        validate_identifier(&id)?;
        Ok(Self {
            id,
            aliases: BTreeSet::new(),
            models: Vec::new(),
            endpoint,
            auth,
        })
    }

    pub fn alias(mut self, alias: impl Into<String>) -> Result<Self, CatalogError> {
        let alias = alias.into();
        validate_identifier(&alias)?;
        self.aliases.insert(alias);
        Ok(self)
    }

    pub fn model(mut self, model: ModelDescriptor) -> Self {
        self.models.push(model);
        self
    }
    pub fn matches(&self, provider: &str) -> bool {
        self.id == provider || self.aliases.contains(provider)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EndpointDescriptor {
    pub base_url: String,
    pub path_template: String,
    pub formats: BTreeSet<WireFormat>,
}

impl EndpointDescriptor {
    pub fn validate(&self) -> Result<(), CatalogError> {
        validate_url_template(&self.base_url)?;
        validate_path_template(&self.path_template)?;
        if self.formats.is_empty() {
            return Err(CatalogError::InvalidEndpoint(
                "at least one wire format is required".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum AuthDescriptor {
    None,
    BearerHeader { header: String },
    ApiKeyHeader { header: String },
    QueryParameter { name: String },
    CustomHeader { name: String },
}

impl AuthDescriptor {
    pub fn validate(&self) -> Result<(), CatalogError> {
        let name = match self {
            Self::None => return Ok(()),
            Self::BearerHeader { header }
            | Self::ApiKeyHeader { header }
            | Self::CustomHeader { name: header } => header,
            Self::QueryParameter { name } => name,
        };
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(CatalogError::InvalidAuth(
                "invalid header or parameter name".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CatalogError {
    InvalidIdentifier(String),
    InvalidEndpoint(String),
    InvalidAuth(String),
    InvalidRule(String),
    CycleDetected,
    DepthExceeded,
}

impl fmt::Display for CatalogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for CatalogError {}

pub fn validate_identifier(value: &str) -> Result<(), CatalogError> {
    if value.is_empty()
        || value.len() > 128
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.' || b == b'/')
    {
        return Err(CatalogError::InvalidIdentifier(value.into()));
    }
    Ok(())
}

pub fn validate_url_template(value: &str) -> Result<(), CatalogError> {
    if value.contains("{{") || value.contains("}}") || value.contains('\r') || value.contains('\n')
    {
        return Err(CatalogError::InvalidEndpoint(
            "URL must be HTTP(S), newline-free, and contain no secret template".into(),
        ));
    }
    if value.contains('{') || value.contains('}') {
        return Err(CatalogError::InvalidEndpoint(
            "URL templates cannot contain placeholders".into(),
        ));
    }
    let url = Url::parse(value).map_err(|_| {
        CatalogError::InvalidEndpoint("URL must be absolute and have a valid host".into())
    })?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(CatalogError::InvalidEndpoint(
            "URL must be absolute HTTP(S) without credentials, query, or fragment".into(),
        ));
    }
    if url.scheme() == "http"
        && !url.host().is_some_and(|host| match host {
            Host::Domain(name) => {
                name.eq_ignore_ascii_case("localhost")
                    || name.to_ascii_lowercase().ends_with(".localhost")
            }
            Host::Ipv4(ip) => ip.is_loopback(),
            Host::Ipv6(ip) => ip.is_loopback(),
        })
    {
        return Err(CatalogError::InvalidEndpoint(
            "plain HTTP is allowed only for loopback endpoints".into(),
        ));
    }
    Ok(())
}

pub fn validate_path_template(value: &str) -> Result<(), CatalogError> {
    if !value.starts_with('/')
        || value.contains("//")
        || value.contains("..")
        || value.contains('\n')
        || value.contains("{{")
        || value.contains("}}")
    {
        return Err(CatalogError::InvalidEndpoint(
            "invalid path template".into(),
        ));
    }
    for segment in value.split('/') {
        if segment.starts_with('{') && segment.ends_with('}') && segment.len() > 2 {
            continue;
        }
        if segment.contains('{') || segment.contains('}') {
            return Err(CatalogError::InvalidEndpoint(
                "malformed path placeholder".into(),
            ));
        }
    }
    Ok(())
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RuleSelector {
    ProviderModel { provider: String, model: String },
    Model(String),
    Glob(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CapabilityRule {
    pub selector: RuleSelector,
    pub capability: Capability,
}

#[derive(Clone, Debug, Default)]
pub struct Catalog {
    rules: Vec<CapabilityRule>,
    floor: Option<Capability>,
}

impl Catalog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, rule: CapabilityRule) -> Result<(), CatalogError> {
        match &rule.selector {
            RuleSelector::ProviderModel { provider, model } => {
                validate_identifier(provider)?;
                validate_identifier(model)?;
            }
            RuleSelector::Model(model) => validate_identifier(model)?,
            RuleSelector::Glob(pattern) => {
                if pattern.is_empty() {
                    return Err(CatalogError::InvalidRule("empty glob".into()));
                }
            }
        }
        self.rules.push(rule);
        Ok(())
    }

    pub fn set_floor(&mut self, capability: Capability) {
        self.floor = Some(capability);
    }

    /// Precedence is exact provider/model, exact model, ordered glob, then floor.
    pub fn resolve(&self, provider: Option<&str>, model: &str) -> Option<Capability> {
        if let Some(provider) = provider
            && let Some(cap) = self.rules.iter().find_map(|r| match &r.selector {
                RuleSelector::ProviderModel {
                    provider: p,
                    model: m,
                } if p == provider && m == model => Some(&r.capability),
                _ => None,
            })
        {
            return Some(cap.clone());
        }
        if let Some(cap) = self.rules.iter().find_map(|r| match &r.selector {
            RuleSelector::Model(m) if m == model => Some(&r.capability),
            _ => None,
        }) {
            return Some(cap.clone());
        }
        if let Some(cap) = self.rules.iter().find_map(|r| match &r.selector {
            RuleSelector::Glob(pattern) if glob_matches(pattern, model) => Some(&r.capability),
            _ => None,
        }) {
            return Some(cap.clone());
        }
        self.floor.clone()
    }
}

fn glob_matches(pattern: &str, value: &str) -> bool {
    let (mut p, mut v, mut star, mut mark) = (0usize, 0usize, None, 0usize);
    let pc: Vec<char> = pattern.chars().collect();
    let vc: Vec<char> = value.chars().collect();
    while v < vc.len() {
        if p < pc.len() && (pc[p] == '?' || pc[p] == vc[v]) {
            p += 1;
            v += 1;
        } else if p < pc.len() && pc[p] == '*' {
            star = Some(p);
            p += 1;
            mark = v;
        } else if let Some(s) = star {
            p = s + 1;
            mark += 1;
            v = mark;
        } else {
            return false;
        }
    }
    while p < pc.len() && pc[p] == '*' {
        p += 1;
    }
    p == pc.len()
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum ExclusionReason {
    ProviderDisabled,
    ServiceMismatch,
    WireFormatUnsupported,
    ModalityUnsupported,
    ToolsUnavailable,
    ReasoningUnavailable,
    ContextLimitExceeded,
    OutputLimitExceeded,
    InputBytesLimitExceeded,
    BatchLimitExceeded,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RequestRequirements {
    pub service: ServiceKind,
    pub wire_format: WireFormat,
    pub modality: Modality,
    pub tools: bool,
    pub reasoning: bool,
    pub context_tokens: Option<u32>,
    pub output_tokens: Option<u32>,
    pub input_bytes: Option<u64>,
    pub batch_items: Option<u32>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Eligibility {
    pub eligible: bool,
    pub reasons: Vec<ExclusionReason>,
}

pub fn check_eligibility(capability: &Capability, request: &RequestRequirements) -> Eligibility {
    let mut reasons = Vec::new();
    if capability.service != request.service {
        reasons.push(ExclusionReason::ServiceMismatch);
    }
    if !capability.wire_formats.contains(&request.wire_format) {
        reasons.push(ExclusionReason::WireFormatUnsupported);
    }
    if !capability.modalities.contains(&request.modality) {
        reasons.push(ExclusionReason::ModalityUnsupported);
    }
    if request.tools && !capability.tools {
        reasons.push(ExclusionReason::ToolsUnavailable);
    }
    if request.reasoning && !capability.reasoning {
        reasons.push(ExclusionReason::ReasoningUnavailable);
    }
    if over(request.context_tokens, capability.limits.context_tokens) {
        reasons.push(ExclusionReason::ContextLimitExceeded);
    }
    if over(request.output_tokens, capability.limits.max_output_tokens) {
        reasons.push(ExclusionReason::OutputLimitExceeded);
    }
    if over(request.input_bytes, capability.limits.max_input_bytes) {
        reasons.push(ExclusionReason::InputBytesLimitExceeded);
    }
    if over(request.batch_items, capability.limits.max_batch_items) {
        reasons.push(ExclusionReason::BatchLimitExceeded);
    }
    Eligibility {
        eligible: reasons.is_empty(),
        reasons,
    }
}
fn over<T: Ord>(requested: Option<T>, limit: Option<T>) -> bool {
    matches!((requested, limit), (Some(r), Some(l)) if r > l)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComboNode {
    pub name: String,
    pub capability: Capability,
    pub children: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ComboGraph {
    pub nodes: BTreeMap<String, ComboNode>,
}

impl ComboGraph {
    pub fn aggregate(&self, root: &str, max_depth: usize) -> Result<Capability, CatalogError> {
        let mut visiting = HashSet::new();
        self.aggregate_inner(root, 0, max_depth, &mut visiting)
    }

    fn aggregate_inner(
        &self,
        name: &str,
        depth: usize,
        max_depth: usize,
        visiting: &mut HashSet<String>,
    ) -> Result<Capability, CatalogError> {
        if depth > max_depth {
            return Err(CatalogError::DepthExceeded);
        }
        if !visiting.insert(name.to_owned()) {
            return Err(CatalogError::CycleDetected);
        }
        let node = self
            .nodes
            .get(name)
            .ok_or_else(|| CatalogError::InvalidRule(format!("unknown combo node: {name}")))?;
        let mut result = node.capability.clone();
        for child in &node.children {
            let child_cap = self.aggregate_inner(child, depth + 1, max_depth, visiting)?;
            result = aggregate_capabilities(&result, &child_cap);
        }
        visiting.remove(name);
        Ok(result)
    }
}

/// Combines a chain conservatively: modality union, tools intersection, primary
/// reasoning (the root/left capability), and minimum finite limits.
pub fn aggregate_capabilities(primary: &Capability, secondary: &Capability) -> Capability {
    let mut result = primary.clone();
    result
        .modalities
        .extend(secondary.modalities.iter().cloned());
    result
        .wire_formats
        .retain(|f| secondary.wire_formats.contains(f));
    result.tools &= secondary.tools;
    result.limits = primary.limits.min_with(&secondary.limits);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cap(
        service: ServiceKind,
        modality: Modality,
        format: WireFormat,
        context: u32,
        output: u32,
    ) -> Capability {
        let mut c = Capability::new(service, Provenance::new("test"));
        c.modalities.insert(modality);
        c.wire_formats.insert(format);
        c.limits.context_tokens = Some(context);
        c.limits.max_output_tokens = Some(output);
        c
    }

    #[test]
    fn precedence_provider_model_model_glob_floor() {
        let mut cat = Catalog::new();
        cat.set_floor(cap(
            ServiceKind::Chat,
            Modality::Text,
            WireFormat::Json,
            1,
            1,
        ));
        cat.add(CapabilityRule {
            selector: RuleSelector::Glob("gpt-*".into()),
            capability: cap(ServiceKind::Chat, Modality::Text, WireFormat::Json, 2, 2),
        })
        .unwrap();
        cat.add(CapabilityRule {
            selector: RuleSelector::Model("gpt-pro".into()),
            capability: cap(ServiceKind::Chat, Modality::Text, WireFormat::Json, 3, 3),
        })
        .unwrap();
        cat.add(CapabilityRule {
            selector: RuleSelector::ProviderModel {
                provider: "p".into(),
                model: "gpt-pro".into(),
            },
            capability: cap(ServiceKind::Chat, Modality::Text, WireFormat::Json, 4, 4),
        })
        .unwrap();
        assert_eq!(
            cat.resolve(Some("p"), "gpt-pro")
                .unwrap()
                .limits
                .context_tokens,
            Some(4)
        );
        assert_eq!(
            cat.resolve(Some("x"), "gpt-pro")
                .unwrap()
                .limits
                .context_tokens,
            Some(3)
        );
        assert_eq!(
            cat.resolve(None, "gpt-mini").unwrap().limits.context_tokens,
            Some(2)
        );
        assert_eq!(
            cat.resolve(None, "other").unwrap().limits.context_tokens,
            Some(1)
        );
    }

    #[test]
    fn restrictions_never_widen() {
        let mut broad = cap(ServiceKind::Chat, Modality::Text, WireFormat::Json, 100, 50);
        broad.tools = true;
        broad.reasoning = true;
        let mut narrow = cap(ServiceKind::Chat, Modality::Text, WireFormat::Json, 10, 5);
        narrow.tools = false;
        narrow.reasoning = false;
        narrow.modalities.insert(Modality::Image);
        broad.constrain_by(&narrow);
        assert_eq!(broad.limits.context_tokens, Some(10));
        assert!(!broad.tools);
        assert!(!broad.reasoning);
        assert!(!broad.modalities.contains(&Modality::Image));
    }

    #[test]
    fn safe_floor_and_aliases() {
        let endpoint = EndpointDescriptor {
            base_url: "https://example.test".into(),
            path_template: "/v1/{model}".into(),
            formats: [WireFormat::Json].into_iter().collect(),
        };
        endpoint.validate().unwrap();
        let model = ModelDescriptor::new(
            "canonical",
            cap(ServiceKind::Chat, Modality::Text, WireFormat::Json, 1, 1),
        )
        .unwrap()
        .alias("friendly")
        .unwrap();
        assert!(model.matches("friendly"));
        let provider = ProviderDescriptor::new(
            "provider",
            endpoint,
            AuthDescriptor::BearerHeader {
                header: "Authorization".into(),
            },
        )
        .unwrap()
        .alias("p")
        .unwrap()
        .model(model);
        assert!(provider.matches("p"));
    }

    #[test]
    fn aggregate_is_conservative_and_unions_modalities() {
        let mut a = cap(ServiceKind::Chat, Modality::Text, WireFormat::Json, 100, 40);
        a.tools = true;
        a.reasoning = true;
        let mut b = cap(ServiceKind::Chat, Modality::Image, WireFormat::Json, 20, 10);
        b.tools = false;
        let c = aggregate_capabilities(&a, &b);
        assert!(c.modalities.contains(&Modality::Text) && c.modalities.contains(&Modality::Image));
        assert!(!c.tools && c.reasoning);
        assert_eq!(c.limits.context_tokens, Some(20));
        assert_eq!(c.limits.max_output_tokens, Some(10));
    }

    #[test]
    fn combo_cycle_and_depth_are_guarded() {
        let c = cap(ServiceKind::Chat, Modality::Text, WireFormat::Json, 10, 10);
        let mut graph = ComboGraph::default();
        graph.nodes.insert(
            "a".into(),
            ComboNode {
                name: "a".into(),
                capability: c.clone(),
                children: vec!["b".into()],
            },
        );
        graph.nodes.insert(
            "b".into(),
            ComboNode {
                name: "b".into(),
                capability: c.clone(),
                children: vec!["a".into()],
            },
        );
        assert_eq!(graph.aggregate("a", 10), Err(CatalogError::CycleDetected));
        graph.nodes.get_mut("b").unwrap().children.clear();
        assert_eq!(graph.aggregate("a", 0), Err(CatalogError::DepthExceeded));
    }

    #[test]
    fn eligibility_returns_structured_reasons() {
        let c = cap(ServiceKind::Chat, Modality::Text, WireFormat::Json, 8, 4);
        let req = RequestRequirements {
            service: ServiceKind::Image,
            wire_format: WireFormat::Sse,
            modality: Modality::Image,
            tools: true,
            reasoning: false,
            context_tokens: Some(9),
            output_tokens: Some(5),
            input_bytes: None,
            batch_items: None,
        };
        let result = check_eligibility(&c, &req);
        assert!(!result.eligible);
        assert!(result.reasons.contains(&ExclusionReason::ServiceMismatch));
        assert!(
            result
                .reasons
                .contains(&ExclusionReason::ContextLimitExceeded)
        );
        assert!(result.reasons.contains(&ExclusionReason::ToolsUnavailable));
    }

    #[test]
    fn endpoint_and_auth_reject_secrets_and_bad_templates() {
        assert!(validate_url_template("https://x.test/{{secret:key}}/v1").is_err());
        assert!(validate_url_template("https://user:secret@x.test/v1").is_err());
        assert!(validate_url_template("https://x.test/v1?key=secret").is_err());
        assert!(validate_url_template("https://x.test/#fragment").is_err());
        assert!(validate_url_template("http://example.test/v1").is_err());
        assert!(validate_url_template("http://127.0.0.1:11434/v1").is_ok());
        assert!(validate_url_template("https://not a host/").is_err());
        assert!(validate_path_template("/v1/../models").is_err());
        assert!(
            AuthDescriptor::ApiKeyHeader {
                header: "X-Api-Key".into()
            }
            .validate()
            .is_ok()
        );
        assert!(
            AuthDescriptor::CustomHeader {
                name: "X Bad".into()
            }
            .validate()
            .is_err()
        );
    }
}
