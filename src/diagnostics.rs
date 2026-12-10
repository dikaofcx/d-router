use crate::config::{AppConfig, ModelCapability, Provider};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigDiagnostic {
    pub code: &'static str,
    pub message: String,
}

/// Find structurally ambiguous or unroutable configuration without mutating it or making network calls.
pub fn diagnose_config(config: &AppConfig) -> Vec<ConfigDiagnostic> {
    let mut diagnostics = Vec::new();
    let mut provider_ids = HashSet::new();
    let mut providers_by_id: HashMap<&str, Vec<&Provider>> = HashMap::new();
    let mut provider_model_aliases = HashSet::new();

    for (provider_index, provider) in config.providers.iter().enumerate() {
        let id = provider.id.as_str();
        if id.trim().is_empty() || id.trim() != id || id.chars().any(char::is_control) {
            report(
                &mut diagnostics,
                "provider.id.invalid",
                format!("Provider at index {provider_index} has an empty or malformed ID"),
            );
        }
        if !provider_ids.insert(id) {
            report(
                &mut diagnostics,
                "provider.id.duplicate",
                format!("Provider ID '{id}' is used more than once"),
            );
        }
        providers_by_id.entry(id).or_default().push(provider);
        if let Err(message) = provider.validate_auth_capability() {
            let code = if message.contains("credential") {
                "auth.credential.mismatch"
            } else {
                "auth.descriptor.invalid"
            };
            report(
                &mut diagnostics,
                code,
                format!("Provider '{id}' has invalid auth configuration: {message}"),
            );
        }

        let mut aliases = HashSet::new();
        for (model_index, model) in provider.models.iter().enumerate() {
            if model.alias.trim().is_empty()
                || model.alias.trim() != model.alias
                || model.alias.chars().any(char::is_control)
            {
                report(
                    &mut diagnostics,
                    "model.alias.invalid",
                    format!(
                        "Provider '{id}' has an empty or malformed model alias at index {model_index}"
                    ),
                );
            }
            if !aliases.insert(model.alias.as_str()) {
                report(
                    &mut diagnostics,
                    "model.alias.duplicate",
                    format!(
                        "Provider '{id}' defines model alias '{}' more than once",
                        model.alias
                    ),
                );
            }
            provider_model_aliases.insert(model.alias.as_str());

            if model.upstream.trim().is_empty()
                || model.upstream.trim() != model.upstream
                || model.upstream.chars().any(char::is_control)
            {
                report(
                    &mut diagnostics,
                    "model.upstream.invalid",
                    format!(
                        "Provider '{id}' model '{}' has an empty or malformed upstream model ID",
                        model.alias
                    ),
                );
            }
            if model.max_output_tokens == Some(0) {
                report(
                    &mut diagnostics,
                    "model.capacity.invalid",
                    format!(
                        "Provider '{id}' model '{}' has a zero output-token capacity",
                        model.alias
                    ),
                );
            }
            if model.capabilities.as_ref().is_some_and(|capabilities| {
                let mut seen = HashSet::<ModelCapability>::new();
                capabilities
                    .iter()
                    .any(|capability| !seen.insert(*capability))
            }) {
                report(
                    &mut diagnostics,
                    "model.capability.duplicate",
                    format!(
                        "Provider '{id}' model '{}' declares a capability more than once",
                        model.alias
                    ),
                );
            }
        }
    }

    let mut combo_ids = HashSet::new();
    let mut combo_names = HashSet::new();
    for (combo_index, combo) in config.combos.iter().enumerate() {
        if combo.id.trim().is_empty()
            || combo.id.trim() != combo.id
            || combo.id.chars().any(char::is_control)
        {
            report(
                &mut diagnostics,
                "combo.id.invalid",
                format!("Combo at index {combo_index} has an empty or malformed ID"),
            );
        }
        if !combo_ids.insert(combo.id.as_str()) {
            report(
                &mut diagnostics,
                "combo.id.duplicate",
                format!("Combo ID '{}' is used more than once", combo.id),
            );
        }
        if combo.name.trim().is_empty()
            || combo.name.trim() != combo.name
            || combo.name.chars().any(char::is_control)
        {
            report(
                &mut diagnostics,
                "combo.name.invalid",
                format!(
                    "Combo '{}' has an empty or malformed public model name",
                    combo.id
                ),
            );
        }
        if !combo_names.insert(combo.name.as_str()) {
            report(
                &mut diagnostics,
                "combo.name.duplicate",
                format!("Combo model name '{}' is used more than once", combo.name),
            );
        }
        if provider_model_aliases.contains(combo.name.as_str()) {
            report(
                &mut diagnostics,
                "model.combo.name_conflict",
                format!(
                    "Combo model name '{}' conflicts with a provider model alias",
                    combo.name
                ),
            );
        }
        if !(2..=12).contains(&combo.targets.len()) {
            report(
                &mut diagnostics,
                "combo.targets.count",
                format!(
                    "Combo '{}' has {} targets; managed combos require between 2 and 12",
                    combo.name,
                    combo.targets.len()
                ),
            );
        }

        let mut target_keys = HashSet::new();
        let mut active_targets = 0;
        for (target_index, target) in combo.targets.iter().enumerate() {
            if !target_keys.insert((target.provider_id.as_str(), target.model_alias.as_str())) {
                report(
                    &mut diagnostics,
                    "combo.target.duplicate",
                    format!(
                        "Combo '{}' repeats target '{} / {}'",
                        combo.name, target.provider_id, target.model_alias
                    ),
                );
            }
            let Some(providers) = providers_by_id.get(target.provider_id.as_str()) else {
                report(
                    &mut diagnostics,
                    "combo.target.provider_missing",
                    format!(
                        "Combo '{}' references unknown provider ID '{}'",
                        combo.name, target.provider_id
                    ),
                );
                continue;
            };
            if providers.len() != 1 {
                report(
                    &mut diagnostics,
                    "combo.target.provider_ambiguous",
                    format!(
                        "Combo '{}' target provider ID '{}' is ambiguous",
                        combo.name, target.provider_id
                    ),
                );
            }
            let provider = providers
                .iter()
                .find(|provider| provider.enabled)
                .copied()
                .unwrap_or(providers[0]);
            let matching_models = provider
                .models
                .iter()
                .filter(|model| model.alias == target.model_alias)
                .count();
            if matching_models == 0 {
                report(
                    &mut diagnostics,
                    "combo.target.model_missing",
                    format!(
                        "Combo '{}' references missing model alias '{}' on provider '{}'",
                        combo.name, target.model_alias, target.provider_id
                    ),
                );
            }
            if matching_models > 1 {
                report(
                    &mut diagnostics,
                    "combo.target.model_ambiguous",
                    format!(
                        "Combo '{}' target model alias '{}' is ambiguous on provider '{}'",
                        combo.name, target.model_alias, target.provider_id
                    ),
                );
            }
            if !provider.enabled {
                report(
                    &mut diagnostics,
                    "combo.target.provider_disabled",
                    format!(
                        "Combo '{}' contains a target on disabled provider '{}'",
                        combo.name, target.provider_id
                    ),
                );
            }
            if target.enabled
                && provider.enabled
                && matching_models == 1
                && (combo.strategy != crate::config::ComboStrategy::Strict || target_index == 0)
            {
                active_targets += 1;
            }
        }
        if combo.strategy == crate::config::ComboStrategy::Fusion && active_targets < 3 {
            report(
                &mut diagnostics,
                "combo.fusion.targets.active",
                format!(
                    "Fusion combo '{}' has fewer than two active panels and one active judge",
                    combo.name
                ),
            );
        }
        if !combo.targets.is_empty() && active_targets == 0 {
            report(
                &mut diagnostics,
                "combo.no_active_targets",
                format!("Combo '{}' has no currently routable targets", combo.name),
            );
        }
    }

    diagnostics
}

fn report(diagnostics: &mut Vec<ConfigDiagnostic>, code: &'static str, message: String) {
    diagnostics.push(ConfigDiagnostic { code, message });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DoctorLevel {
    Ok,
    Warning,
    Error,
}

impl DoctorLevel {
    fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warning => "warning",
            Self::Error => "error",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DoctorCheck {
    pub code: String,
    pub status: DoctorLevel,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DoctorReport {
    pub status: DoctorLevel,
    pub checks: Vec<DoctorCheck>,
}

impl DoctorReport {
    pub fn has_errors(&self) -> bool {
        self.status == DoctorLevel::Error
    }

    pub fn render_text(&self) -> String {
        let mut output = format!("D-router doctor: {}\n", self.status.as_str());
        for check in &self.checks {
            output.push_str(&format!(
                "[{}] {}: {}\n",
                check.status.as_str(),
                check.code,
                check.message
            ));
        }
        output
    }
}

const MAX_DOCTOR_CONFIG_DIAGNOSTICS: usize = 100;

/// Build an offline readiness report. Messages intentionally omit config values and secrets.
pub fn doctor_report(
    config: &AppConfig,
    bind_host: &str,
    bind_port: u16,
    api_auth_configured: bool,
    admin_token_configured: bool,
    database_readiness: Result<(), &'static str>,
) -> DoctorReport {
    let mut checks = Vec::new();
    let bind_ip = bind_host.parse::<IpAddr>();
    match &bind_ip {
        Ok(_) => checks.push(DoctorCheck {
            code: "bind.address".to_owned(),
            status: DoctorLevel::Ok,
            message: format!("Configured bind address is valid (port {bind_port})."),
        }),
        Err(_) => checks.push(DoctorCheck {
            code: "bind.address".to_owned(),
            status: DoctorLevel::Error,
            message: "Bind host must be a valid IP address.".to_owned(),
        }),
    }

    if let Ok(ip) = bind_ip {
        let (status, message) = if ip.is_loopback() {
            (
                DoctorLevel::Ok,
                "Loopback-only binding is suitable for local use.".to_owned(),
            )
        } else if api_auth_configured && admin_token_configured {
            (
                DoctorLevel::Ok,
                "Remote binding has both API authentication and an admin token configured."
                    .to_owned(),
            )
        } else {
            (
                DoctorLevel::Error,
                "Remote binding requires an active API key and D_ROUTER_ADMIN_TOKEN.".to_owned(),
            )
        };
        checks.push(DoctorCheck {
            code: "security.remote_bind".to_owned(),
            status,
            message,
        });
    }

    match database_readiness {
        Ok(()) => checks.push(DoctorCheck {
            code: "storage.sqlite".to_owned(),
            status: DoctorLevel::Ok,
            message: "SQLite is readable and ready.".to_owned(),
        }),
        Err("storage_busy") => checks.push(DoctorCheck {
            code: "storage.sqlite".to_owned(),
            status: DoctorLevel::Error,
            message: "SQLite is busy; retry after the current operation finishes.".to_owned(),
        }),
        Err(_) => checks.push(DoctorCheck {
            code: "storage.sqlite".to_owned(),
            status: DoctorLevel::Error,
            message: "SQLite is unavailable or has an invalid schema.".to_owned(),
        }),
    }

    let config_diagnostics = diagnose_config(config);
    if config_diagnostics.is_empty() {
        checks.push(DoctorCheck {
            code: "config.consistency".to_owned(),
            status: DoctorLevel::Ok,
            message: "No structural configuration issues were found.".to_owned(),
        });
    } else {
        for diagnostic in config_diagnostics
            .iter()
            .take(MAX_DOCTOR_CONFIG_DIAGNOSTICS)
        {
            checks.push(DoctorCheck {
                code: diagnostic.code.to_owned(),
                status: DoctorLevel::Warning,
                message: "Configuration issue detected; review provider, model, or combo settings."
                    .to_owned(),
            });
        }
        if config_diagnostics.len() > MAX_DOCTOR_CONFIG_DIAGNOSTICS {
            checks.push(DoctorCheck {
                code: "config.diagnostics_truncated".to_owned(),
                status: DoctorLevel::Warning,
                message: format!(
                    "Only the first {MAX_DOCTOR_CONFIG_DIAGNOSTICS} of {} configuration issues are shown.",
                    config_diagnostics.len()
                ),
            });
        }
    }

    if config.providers.iter().any(|provider| provider.enabled) {
        checks.push(DoctorCheck {
            code: "provider.enabled".to_owned(),
            status: DoctorLevel::Ok,
            message: "At least one provider is enabled; provider connectivity was not tested."
                .to_owned(),
        });
    } else {
        checks.push(DoctorCheck {
            code: "provider.enabled".to_owned(),
            status: DoctorLevel::Warning,
            message: "No provider is enabled; add one in the dashboard before routing requests."
                .to_owned(),
        });
    }

    let status = if checks
        .iter()
        .any(|check| check.status == DoctorLevel::Error)
    {
        DoctorLevel::Error
    } else if checks
        .iter()
        .any(|check| check.status == DoctorLevel::Warning)
    {
        DoctorLevel::Warning
    } else {
        DoctorLevel::Ok
    };
    DoctorReport { status, checks }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{
        AccountSelection, ApiFormat, AppConfig, ComboStrategy, ComboTarget, ModelCapability,
        ModelCombo, ModelMapping, Tier,
    };

    fn model(alias: &str, upstream: &str) -> ModelMapping {
        ModelMapping {
            alias: alias.to_owned(),
            upstream: upstream.to_owned(),
            capabilities: None,
            max_output_tokens: None,
        }
    }

    fn provider(id: &str, enabled: bool, models: Vec<ModelMapping>) -> Provider {
        Provider {
            id: id.to_owned(),
            name: format!("Provider {id}"),
            base_url: "https://api.example.test/v1".to_owned(),
            format: ApiFormat::OpenAi,
            tier: Tier::default(),
            priority: 0,
            enabled,
            models,
            api_key: Some("must-not-appear-in-diagnostics".to_owned()),
            oauth: None,
            accounts: Vec::new(),
            account_selection: AccountSelection::default(),
            auth: None,
            monthly_budget_usd: None,
        }
    }

    fn combo(id: &str, name: &str, targets: Vec<ComboTarget>) -> ModelCombo {
        ModelCombo {
            id: id.to_owned(),
            sticky_limit: 1,
            name: name.to_owned(),
            strategy: ComboStrategy::Sequential,
            targets,
        }
    }

    fn target(provider_id: &str, model_alias: &str) -> ComboTarget {
        ComboTarget {
            provider_id: provider_id.to_owned(),
            model_alias: model_alias.to_owned(),
            enabled: true,
        }
    }

    #[test]
    fn valid_shared_alias_fallbacks_and_combo_are_not_reported() {
        let config = AppConfig {
            providers: vec![
                provider("provider-a", true, vec![model("shared", "model-a")]),
                provider("provider-b", true, vec![model("shared", "model-b")]),
            ],
            combos: vec![combo(
                "combo-1",
                "combined",
                vec![
                    target("provider-a", "shared"),
                    target("provider-b", "shared"),
                ],
            )],
            ..AppConfig::default()
        };

        assert!(diagnose_config(&config).is_empty());
    }

    #[test]
    fn identifies_provider_model_and_combo_conflicts_in_stable_order() {
        let mut config = AppConfig {
            providers: vec![
                provider(
                    "provider-a",
                    true,
                    vec![model("repeat", "model-a"), model("repeat", "model-b")],
                ),
                provider("provider-a", true, vec![model("claimed-name", "model-c")]),
            ],
            combos: vec![combo(
                "combo-1",
                "claimed-name",
                vec![target("provider-a", "repeat"), target("missing", "none")],
            )],
            ..AppConfig::default()
        };
        config.combos.push(combo(
            "combo-1",
            "claimed-name",
            vec![
                target("provider-a", "repeat"),
                target("provider-a", "repeat"),
            ],
        ));

        let diagnostics = diagnose_config(&config);
        let codes = diagnostics
            .iter()
            .map(|diagnostic| diagnostic.code)
            .collect::<Vec<_>>();
        assert_eq!(
            codes,
            [
                "model.alias.duplicate",
                "provider.id.duplicate",
                "model.combo.name_conflict",
                "combo.target.provider_ambiguous",
                "combo.target.model_ambiguous",
                "combo.target.provider_missing",
                "combo.no_active_targets",
                "combo.id.duplicate",
                "combo.name.duplicate",
                "model.combo.name_conflict",
                "combo.target.provider_ambiguous",
                "combo.target.model_ambiguous",
                "combo.target.duplicate",
                "combo.target.provider_ambiguous",
                "combo.target.model_ambiguous",
                "combo.no_active_targets",
            ]
        );
        assert!(diagnostics.iter().all(|diagnostic| {
            !diagnostic
                .message
                .contains("must-not-appear-in-diagnostics")
        }));
    }

    #[test]
    fn auth_mismatch_diagnostic_is_secret_free() {
        let mut provider = provider("auth", true, vec![model("m", "upstream")]);
        provider.auth = Some(crate::config::AuthCapability {
            modes: vec![],
            placement: crate::config::AuthPlacement::Default,
        });
        provider.api_key = Some("sentinel-secret".to_owned());
        let diagnostics = diagnose_config(&AppConfig {
            providers: vec![provider],
            ..AppConfig::default()
        });
        assert!(
            diagnostics
                .iter()
                .any(|item| item.code == "auth.credential.mismatch")
        );
        assert!(
            diagnostics
                .iter()
                .all(|item| !item.message.contains("sentinel-secret"))
        );
    }

    #[test]
    fn reports_disabled_targets_and_unroutable_combos() {
        let mut declared_model = model("model", "upstream");
        declared_model.capabilities = Some(vec![ModelCapability::Images, ModelCapability::Images]);
        let config = AppConfig {
            providers: vec![provider("disabled", false, vec![declared_model])],
            combos: vec![combo(
                "combo",
                "combo-model",
                vec![target("disabled", "model"), target("missing", "model")],
            )],
            ..AppConfig::default()
        };

        let codes = diagnose_config(&config)
            .into_iter()
            .map(|diagnostic| diagnostic.code)
            .collect::<Vec<_>>();
        assert_eq!(
            codes,
            [
                "model.capability.duplicate",
                "combo.target.provider_disabled",
                "combo.target.provider_missing",
                "combo.no_active_targets",
            ]
        );
    }

    #[test]
    fn paused_targets_are_not_counted_as_routable_or_promoted_in_strict_and_fusion() {
        let mut sequential = combo(
            "paused-sequential",
            "paused-sequential",
            vec![target("provider-a", "model"), target("provider-b", "model")],
        );
        sequential
            .targets
            .iter_mut()
            .for_each(|target| target.enabled = false);

        let mut strict = combo(
            "strict-no-promotion",
            "strict-no-promotion",
            vec![target("provider-a", "model"), target("provider-b", "model")],
        );
        strict.strategy = ComboStrategy::Strict;
        strict.targets[0].enabled = false;

        let mut fusion = combo(
            "fusion-paused-judge",
            "fusion-paused-judge",
            vec![
                target("provider-a", "model"),
                target("provider-b", "model"),
                target("provider-c", "model"),
            ],
        );
        fusion.strategy = ComboStrategy::Fusion;
        fusion.targets[2].enabled = false;

        let config = AppConfig {
            providers: vec![
                provider("provider-a", true, vec![model("model", "a")]),
                provider("provider-b", true, vec![model("model", "b")]),
                provider("provider-c", true, vec![model("model", "c")]),
            ],
            combos: vec![sequential, strict, fusion],
            ..AppConfig::default()
        };
        let codes = diagnose_config(&config)
            .into_iter()
            .map(|diagnostic| diagnostic.code)
            .collect::<Vec<_>>();
        assert_eq!(
            codes
                .iter()
                .filter(|code| **code == "combo.no_active_targets")
                .count(),
            2
        );
        assert!(codes.contains(&"combo.fusion.targets.active"));
    }

    #[test]
    fn doctor_blocks_remote_bind_without_both_auth_layers_and_reports_database_failure() {
        let report = doctor_report(
            &AppConfig::default(),
            "0.0.0.0",
            20128,
            true,
            false,
            Err("storage_unavailable"),
        );

        assert_eq!(report.status, DoctorLevel::Error);
        assert!(report.has_errors());
        assert!(report.checks.iter().any(|check| {
            check.code == "security.remote_bind" && check.status == DoctorLevel::Error
        }));
        assert!(
            report.checks.iter().any(|check| {
                check.code == "storage.sqlite" && check.status == DoctorLevel::Error
            })
        );
    }

    #[test]
    fn doctor_allows_loopback_without_credentials_but_warns_when_no_provider_is_enabled() {
        let report = doctor_report(
            &AppConfig::default(),
            "127.0.0.1",
            20128,
            false,
            false,
            Ok(()),
        );

        assert_eq!(report.status, DoctorLevel::Warning);
        assert!(!report.has_errors());
        assert!(report.checks.iter().any(|check| {
            check.code == "security.remote_bind" && check.status == DoctorLevel::Ok
        }));
        assert!(report.checks.iter().any(|check| {
            check.code == "provider.enabled" && check.status == DoctorLevel::Warning
        }));
    }

    #[test]
    fn doctor_report_never_serializes_credentials_or_user_supplied_config_values() {
        let mut invalid = provider(
            "provider-secret-sentinel",
            true,
            vec![model("m", "upstream")],
        );
        invalid.api_key = Some("credential-secret-sentinel".to_owned());
        invalid.auth = Some(crate::config::AuthCapability {
            modes: Vec::new(),
            placement: crate::config::AuthPlacement::Default,
        });
        let config = AppConfig {
            providers: vec![invalid],
            ..AppConfig::default()
        };

        let report = doctor_report(&config, "127.0.0.1", 20128, false, false, Ok(()));
        let output = serde_json::to_string(&report).unwrap();
        assert!(!output.contains("credential-secret-sentinel"));
        assert!(!output.contains("provider-secret-sentinel"));
        assert!(output.contains("auth.credential.mismatch"));
    }
}
