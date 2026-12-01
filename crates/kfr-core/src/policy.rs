//! Shared declarative GPU/platform capability fallback policy evaluator.
//! Evaluates `config/kfr-policy.default.json` identically across Windows and macOS clients.

use std::sync::LazyLock;

use regex_automata::meta::Regex;
use serde::{Deserialize, Deserializer, Serialize};
use thiserror::Error;

const DEFAULT_POLICY_JSON: &str = include_str!("../../../config/kfr-policy.default.json");

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PolicyTable {
    #[serde(deserialize_with = "deserialize_schema_version")]
    pub schema_version: u32,
    pub description: String,
    pub rules: Vec<PolicyRule>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PolicyRule {
    pub id: String,
    pub role: String,
    pub platform: String,
    pub gpu_regex: String,
    pub os_version_regex: String,
    pub disable_codecs: Vec<String>,
    pub disable_chroma_444: bool,
    pub disable_hdr: bool,
    pub max_fps: u16,
    pub reason: String,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PolicyVerdict {
    pub matched_rule_id: Option<String>,
    pub disable_codecs: Vec<String>,
    pub disable_chroma_444: bool,
    pub disable_hdr: bool,
    pub max_fps: u16,
    pub reason: String,
    pub note: String,
}

#[derive(Debug, Error)]
pub enum PolicyError {
    #[error("unsupported GPU policy schema version {0}; expected 1")]
    UnsupportedSchemaVersion(u32),
    #[error("invalid {field} in GPU policy rule {rule_id:?}: {source}")]
    InvalidRegex {
        rule_id: String,
        field: &'static str,
        #[source]
        source: Box<regex_automata::meta::BuildError>,
    },
}

fn deserialize_schema_version<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    let version = u32::deserialize(deserializer)?;
    if version != 1 {
        return Err(serde::de::Error::custom(
            PolicyError::UnsupportedSchemaVersion(version),
        ));
    }
    Ok(version)
}

struct RulePatterns {
    gpu: Regex,
    os_version: Regex,
}

static DEFAULT_POLICY: LazyLock<(PolicyTable, Vec<RulePatterns>)> = LazyLock::new(|| {
    let table = serde_json::from_str(DEFAULT_POLICY_JSON)
        .expect("embedded GPU policy must have a valid schema");
    let patterns = compile_patterns(&table).expect("embedded GPU policy must have valid patterns");
    (table, patterns)
});

pub fn load_default_policy() -> PolicyTable {
    DEFAULT_POLICY.0.clone()
}

/// Evaluates the embedded policy when no OS version was supplied by the caller.
pub fn evaluate_default_policy(role: &str, platform: &str, gpu_name: &str) -> PolicyVerdict {
    evaluate_default_policy_for_os(role, platform, gpu_name, "")
}

/// Evaluates the embedded policy in rule order using the provided OS version.
pub fn evaluate_default_policy_for_os(
    role: &str,
    platform: &str,
    gpu_name: &str,
    os_version: &str,
) -> PolicyVerdict {
    let (table, patterns) = &*DEFAULT_POLICY;
    evaluate_rules(table, patterns, role, platform, gpu_name, os_version)
}

/// Compatibility entry point for callers without an OS version. An invalid
/// table disables streaming. Use `evaluate_policy_for_os` for validation errors.
pub fn evaluate_policy(
    table: &PolicyTable,
    role: &str,
    platform: &str,
    gpu_name: &str,
) -> PolicyVerdict {
    evaluate_policy_for_os(table, role, platform, gpu_name, "").unwrap_or_else(|error| {
        PolicyVerdict {
            matched_rule_id: None,
            disable_codecs: vec!["av1".into(), "hevc".into(), "h264".into()],
            disable_chroma_444: true,
            disable_hdr: true,
            max_fps: 0,
            reason: "InvalidPolicy".into(),
            note: error.to_string(),
        }
    })
}

/// Validates all rules before evaluating them. Pass an empty version to
/// represent an unknown OS version.
pub fn evaluate_policy_for_os(
    table: &PolicyTable,
    role: &str,
    platform: &str,
    gpu_name: &str,
    os_version: &str,
) -> Result<PolicyVerdict, PolicyError> {
    let patterns = compile_patterns(table)?;
    Ok(evaluate_rules(
        table, &patterns, role, platform, gpu_name, os_version,
    ))
}

fn compile_patterns(table: &PolicyTable) -> Result<Vec<RulePatterns>, PolicyError> {
    if table.schema_version != 1 {
        return Err(PolicyError::UnsupportedSchemaVersion(table.schema_version));
    }
    table
        .rules
        .iter()
        .map(|rule| {
            let compile = |field, pattern: &str| {
                Regex::new(pattern).map_err(|source| PolicyError::InvalidRegex {
                    rule_id: rule.id.clone(),
                    field,
                    source: Box::new(source),
                })
            };
            Ok(RulePatterns {
                gpu: compile("gpu_regex", &rule.gpu_regex)?,
                os_version: compile("os_version_regex", &rule.os_version_regex)?,
            })
        })
        .collect()
}

fn evaluate_rules(
    table: &PolicyTable,
    patterns: &[RulePatterns],
    role: &str,
    platform: &str,
    gpu_name: &str,
    os_version: &str,
) -> PolicyVerdict {
    let role = role.trim();
    let platform = platform.trim();
    let gpu_name = gpu_name.trim();
    let os_version = os_version.trim();

    for (rule, patterns) in table.rules.iter().zip(patterns) {
        if (rule.role.eq_ignore_ascii_case("any") || rule.role.eq_ignore_ascii_case(role))
            && rule.platform.eq_ignore_ascii_case(platform)
            && patterns.gpu.is_match(gpu_name)
            && patterns.os_version.is_match(os_version)
        {
            return PolicyVerdict {
                matched_rule_id: Some(rule.id.clone()),
                disable_codecs: rule.disable_codecs.clone(),
                disable_chroma_444: rule.disable_chroma_444,
                disable_hdr: rule.disable_hdr,
                max_fps: rule.max_fps,
                reason: rule.reason.clone(),
                note: rule.note.clone(),
            };
        }
    }

    PolicyVerdict {
        matched_rule_id: None,
        disable_codecs: vec![],
        disable_chroma_444: false,
        disable_hdr: false,
        max_fps: 240,
        reason: "DefaultProfile".into(),
        note: "No restriction rule matched; full hardware profile enabled.".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intel_arc_b580_matches_full_profile_rule() {
        let v = evaluate_default_policy("client", "windows", "Intel(R) Arc(TM) B580 Graphics");
        assert_eq!(
            v.matched_rule_id.as_deref(),
            Some("win-intel-arc-qsv-full-av1-hevc444")
        );
        assert!(v.disable_codecs.is_empty());
        assert!(!v.disable_hdr);
        assert_eq!(v.max_fps, 165);
    }

    #[test]
    fn legacy_intel_hd_4600_disables_hevc_and_av1() {
        let v = evaluate_default_policy("client", "windows", "Intel(R) HD Graphics 4600");
        assert_eq!(
            v.matched_rule_id.as_deref(),
            Some("win-intel-legacy-hd-4000-5000")
        );
        assert_eq!(v.disable_codecs, vec!["av1", "hevc"]);
        assert_eq!(v.max_fps, 60);
    }

    #[test]
    fn apple_m2_disables_hw_av1_decode() {
        let v = evaluate_default_policy("client", "macos", "Apple M2 Pro");
        assert_eq!(
            v.matched_rule_id.as_deref(),
            Some("macos-apple-silicon-m1-m2-no-hw-av1-decode")
        );
        assert_eq!(v.disable_codecs, vec!["av1"]);
    }

    #[test]
    fn apple_m1_and_m2_keep_the_legacy_client_cap() {
        for gpu in ["Apple M1 Max", "Apple M2 Ultra"] {
            let verdict = evaluate_default_policy("client", "macos", gpu);
            assert_eq!(verdict.max_fps, 120);
            assert_eq!(verdict.disable_codecs, ["av1"]);
        }
    }

    #[test]
    fn apple_m3_m4_apply_distinct_host_and_client_profiles() {
        for gpu in ["Apple M3", "Apple M3 Ultra", "Apple M4 Max"] {
            let client = evaluate_default_policy("CLIENT", "macOS", gpu);
            assert_eq!(
                client.matched_rule_id.as_deref(),
                Some("macos-apple-silicon-m3-m4-hw-av1-decode")
            );
            assert!(client.disable_codecs.is_empty());
            assert_eq!(client.max_fps, 240);

            let host = evaluate_default_policy("host", "macos", gpu);
            assert_eq!(
                host.matched_rule_id.as_deref(),
                Some("macos-apple-silicon-m3-m4-no-hw-av1-encode")
            );
            assert_eq!(host.disable_codecs, ["av1"]);
            assert_eq!(host.max_fps, 240);
        }
    }

    #[test]
    fn unrestricted_gpu_caps_at_240_fps() {
        let verdict = evaluate_default_policy("host", "windows", "NVIDIA GeForce RTX 4090");
        assert!(verdict.matched_rule_id.is_none());
        assert!(verdict.disable_codecs.is_empty());
        assert_eq!(verdict.max_fps, 240);
    }

    #[test]
    fn os_version_matches_real_regex_and_rules_keep_their_order() {
        let mut table = load_default_policy();
        let base = table.rules.remove(2);
        let mut specific = base.clone();
        specific.id = "older-windows-build".into();
        specific.os_version_regex = r"^10\.0\.(1904[1-5]|22000)$".into();
        specific.max_fps = 30;
        table.rules = vec![specific, base];
        for (version, expected_fps) in [
            (" 10.0.19045 ", 30),
            ("10.0.22000", 30),
            ("10.0.22621", 60),
            ("", 60),
        ] {
            let verdict = evaluate_policy_for_os(
                &table,
                "client",
                "windows",
                "Intel(R) HD Graphics 4600",
                version,
            )
            .unwrap();
            assert_eq!(verdict.max_fps, expected_fps);
        }
    }

    #[test]
    fn rejects_unsupported_schema_and_malformed_patterns() {
        let json = DEFAULT_POLICY_JSON.replace(r#""schema_version": 1"#, r#""schema_version": 2"#);
        let error = serde_json::from_str::<PolicyTable>(&json).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("unsupported GPU policy schema version 2")
        );

        let mut table = load_default_policy();
        table.schema_version = 0;
        assert!(matches!(
            evaluate_policy_for_os(&table, "client", "macos", "Apple M4", "15.0"),
            Err(PolicyError::UnsupportedSchemaVersion(0))
        ));
        table.schema_version = 1;
        table.rules[0].os_version_regex = "[".into();
        assert!(matches!(
            evaluate_policy_for_os(&table, "client", "macos", "Apple M4", "15.0"),
            Err(PolicyError::InvalidRegex {
                field: "os_version_regex",
                ..
            })
        ));
        table.rules[0].os_version_regex = ".*".into();
        table.rules[0].gpu_regex = "(".into();
        assert!(matches!(
            evaluate_policy_for_os(&table, "client", "macos", "Apple M4", "15.0"),
            Err(PolicyError::InvalidRegex {
                field: "gpu_regex",
                ..
            })
        ));
    }
}
