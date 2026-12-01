//! Shared declarative GPU/platform capability fallback policy evaluator.
//! Evaluates `config/kfr-policy.default.json` identically across Windows and macOS clients.

use serde::{Deserialize, Serialize};

const DEFAULT_POLICY_JSON: &str = include_str!("../../../config/kfr-policy.default.json");

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PolicyTable {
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

pub fn load_default_policy() -> PolicyTable {
    serde_json::from_str(DEFAULT_POLICY_JSON)
        .expect("embedded config/kfr-policy.default.json must be valid JSON")
}

/// Evaluates the embedded `config/kfr-policy.default.json` in rule order.
pub fn evaluate_default_policy(role: &str, platform: &str, gpu_name: &str) -> PolicyVerdict {
    let table = load_default_policy();
    evaluate_policy(&table, role, platform, gpu_name)
}

pub fn evaluate_policy(
    table: &PolicyTable,
    role: &str,
    platform: &str,
    gpu_name: &str,
) -> PolicyVerdict {
    let role_lc = role.trim().to_ascii_lowercase();
    let plat_lc = platform.trim().to_ascii_lowercase();
    let gpu_lc = gpu_name.trim().to_ascii_lowercase();

    for rule in &table.rules {
        let rule_role = rule.role.to_ascii_lowercase();
        if rule_role != "any" && rule_role != role_lc {
            continue;
        }
        if rule.platform.to_ascii_lowercase() != plat_lc {
            continue;
        }
        if matches_gpu_rule(&rule.id, &rule.gpu_regex, &gpu_lc) {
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
        max_fps: 144,
        reason: "DefaultProfile".into(),
        note: "No restriction rule matched; full hardware profile enabled.".into(),
    }
}

fn matches_gpu_rule(rule_id: &str, gpu_regex: &str, gpu_lc: &str) -> bool {
    match rule_id {
        "win-nvidia-kepler-maxwell-no-hevc-444" => {
            gpu_lc.contains("nvidia geforce gtx 6")
                || gpu_lc.contains("nvidia geforce gtx 7")
                || gpu_lc.contains("nvidia geforce gtx 9")
        }
        "win-nvidia-pascal-turing-no-av1-encode" => {
            gpu_lc.contains("nvidia geforce gtx 10")
                || gpu_lc.contains("nvidia geforce gtx 16")
                || gpu_lc.contains("nvidia geforce rtx 20")
                || gpu_lc.contains("nvidia geforce rtx 30")
        }
        "win-intel-legacy-hd-4000-5000" => {
            gpu_lc.contains("intel(r) hd graphics 4") || gpu_lc.contains("intel(r) hd graphics 5")
        }
        "win-intel-arc-qsv-full-av1-hevc444" => {
            gpu_lc.contains("intel(r) arc(tm)") || gpu_lc.contains("intel arc")
        }
        "win-amd-polaris-vega-no-av1" => {
            gpu_lc.contains("amd radeon")
                && (gpu_lc.contains("rx 4") || gpu_lc.contains("rx 5") || gpu_lc.contains("vega"))
        }
        "macos-apple-silicon-m1-m2-no-hw-av1-decode" => {
            gpu_lc.starts_with("apple m1") || gpu_lc.starts_with("apple m2")
        }
        _ => {
            let needle = gpu_regex
                .trim_start_matches("(?i)")
                .replace("\\(", "(")
                .replace("\\)", ")")
                .to_ascii_lowercase();
            !needle.is_empty() && gpu_lc.contains(&needle)
        }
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
}
