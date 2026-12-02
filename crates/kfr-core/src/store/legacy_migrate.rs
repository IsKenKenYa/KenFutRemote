//! One-time migration from legacy scattered JSON files into unified `kfr-state.json`.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use super::identity::decode_hex_fixed;
use super::{KfrAppState, SavedDirectHost, normalize_endpoint, now_unix_secs};

pub fn import_legacy_files_once(root: &Path, state: &mut KfrAppState) {
    let now = now_unix_secs();

    if let Ok(raw) = fs::read_to_string(root.join("lan-direct-pins.json"))
        && let Ok(map) = serde_json::from_str::<HashMap<String, String>>(&raw)
    {
        for (ep, pin) in map {
            if let Ok(norm_ep) = normalize_endpoint(&ep)
                && decode_hex_fixed::<32>(&pin).is_ok()
            {
                state
                    .tofu_pins
                    .insert(norm_ep.to_string(), pin.trim().to_ascii_lowercase());
            }
        }
    }

    if let Ok(raw) = fs::read_to_string(root.join("app-preferences.json"))
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
    {
        if let Some(lang) = val.get("language").and_then(|v| v.as_str())
            && (lang == "en-US" || lang == "zh-CN")
        {
            state.preferences.language = lang.to_owned();
        }
        if let Some(fps) = val.get("targetFps").and_then(|v| v.as_u64()) {
            state.preferences.target_fps = (fps as u16).clamp(30, 240);
        }
        if let Some(kbps) = val.get("bitrateKbps").and_then(|v| v.as_u64()) {
            state.preferences.bitrate_mbps = ((kbps / 1000) as u16).clamp(4, 500);
        }
        if let Some(hosts) = val.get("savedDirectDevices").and_then(|v| v.as_array()) {
            for item in hosts {
                let Some(ep) = item.get("endpoint").and_then(|v| v.as_str()) else {
                    continue;
                };
                let Ok(norm_ep) = normalize_endpoint(ep) else {
                    continue;
                };
                let ep_s = norm_ep.to_string();
                let pin = item
                    .get("spkiPin")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| decode_hex_fixed::<32>(s).is_ok())
                    .or_else(|| state.tofu_pins.get(&ep_s).cloned())
                    .unwrap_or_default();
                let name = item
                    .get("displayName")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&ep_s)
                    .to_owned();
                let platform = item
                    .get("platform")
                    .and_then(|v| v.as_str())
                    .unwrap_or("macos")
                    .to_owned();
                if !pin.is_empty() {
                    state.tofu_pins.insert(ep_s.clone(), pin.clone());
                }
                if !state.saved_hosts.iter().any(|h| h.endpoint == ep_s) {
                    state.saved_hosts.push(SavedDirectHost {
                        id: ep_s.clone(),
                        endpoint: ep_s,
                        display_name: name,
                        platform,
                        spki_sha256_hex: pin,
                        paired: false,
                        added_at_unix: now,
                        last_connected_unix: now,
                    });
                }
            }
        }
    }

    if let Ok(raw) = fs::read_to_string(root.join("assist-prefs.json"))
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
    {
        if let Some(code) = val.get("customCode").and_then(|v| v.as_str())
            && code.len() == 6
            && code.bytes().all(|b| b.is_ascii_digit())
        {
            state.preferences.custom_assist_code = code.to_owned();
        }
        if let Some(pol) = val.get("policy").and_then(|v| v.as_str()) {
            state.preferences.assist_code_policy = match pol.to_ascii_lowercase().as_str() {
                "customonly" | "custom_only" => "custom_only".to_owned(),
                "both" => "both".to_owned(),
                _ => "temp_only".to_owned(),
            };
        }
    }
}

pub fn cleanup_migrated_legacy_files(root: &Path) {
    for name in [
        "app-preferences.json",
        "assist-prefs.json",
        "lan-direct-pins.json",
        "onboarding-prefs.json",
        "diagnostics-prefs.json",
    ] {
        let _ = fs::remove_file(root.join(name));
    }
}
