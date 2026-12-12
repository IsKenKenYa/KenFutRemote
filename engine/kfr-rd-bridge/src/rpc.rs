use std::collections::{BTreeMap, HashSet};

use base::config::keys::{
    OPTION_KFR_AUTO_LOCK_ON_DISCONNECT, OPTION_KFR_CHROMA_444, OPTION_KFR_REMOTE_ASSIST,
    OPTION_KFR_STREAM_BITRATE_MBPS, OPTION_KFR_TRANSPORT_MODE,
};
use hbb_common::config::{
    Config, LanPeers, LocalConfig, OVERWRITE_SETTINGS, PeerConfig,
    preset_permanent_password_storage_is_usable_for_auth,
};
use librustdesk::{audio_service, peer_online};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{
    api,
    config::{self, RPC, STATE, ServerConfig},
    multiproto::{
        TransportMode, settings::parse_bitrate, usb_wired,
    },
    service::{self, Action},
    session,
};

type Response = Result<Value, String>;

const VERIFICATION_METHOD: &str = "verification-method";

#[derive(Deserialize)]
struct PermanentPassword {
    password: String,
    verification_method: Option<VerificationMethod>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyRequest {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EnabledRequest {
    enabled: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApproveMode {
    verification_method: VerificationMethod,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AudioDeviceSelection {
    device_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ServiceControl {
    action: Action,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClipboardPush {
    session_handle: u64,
    text: String,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum VerificationMethod {
    UseBothPasswords,
    UsePermanentPassword,
    UseTemporaryPassword,
}

impl VerificationMethod {
    fn as_str(self) -> &'static str {
        match self {
            Self::UseBothPasswords => "use-both-passwords",
            Self::UsePermanentPassword => "use-permanent-password",
            Self::UseTemporaryPassword => "use-temporary-password",
        }
    }

    fn configured() -> Self {
        match Config::get_option(VERIFICATION_METHOD).as_str() {
            "use-permanent-password" => Self::UsePermanentPassword,
            "use-temporary-password" => Self::UseTemporaryPassword,
            _ => Self::UseBothPasswords,
        }
    }
}

#[derive(Deserialize)]
struct PeerId {
    id: String,
}

#[derive(Deserialize)]
struct BootstrapServer {
    server_url: String,
}

#[derive(Deserialize)]
struct StreamPreset {
    preset: String,
    #[serde(flatten)]
    target: StreamTarget,
}

#[derive(Deserialize)]
struct PreferredCodec {
    codec: String,
    #[serde(flatten)]
    target: StreamTarget,
}

#[derive(Deserialize)]
struct StreamTarget {
    peer_id: Option<String>,
    session_handle: Option<u64>,
}

#[derive(Deserialize)]
struct TransportPreference {
    mode: TransportMode,
    #[serde(flatten)]
    target: StreamTarget,
}

#[derive(Deserialize)]
struct BitratePreference {
    bitrate_mbps: i64,
    #[serde(default)]
    chroma_444: bool,
    #[serde(flatten)]
    target: StreamTarget,
}

#[derive(Deserialize)]
struct PeerAlias {
    id: String,
    alias: String,
}

#[derive(Deserialize)]
struct PeerFavorite {
    id: String,
    favorite: bool,
}

#[derive(Default, Serialize)]
struct Peer {
    id: String,
    alias: String,
    formatted_id: String,
    display_name: String,
    platform: String,
    online: bool,
    favorite: bool,
}

pub(crate) fn call(method: &str, parameters: &str) -> Response {
    if parameters.len() > 64 * 1024 {
        return Err("RPC parameters are too large".into());
    }
    let parameters: Value = serde_json::from_str(parameters).map_err(|_| "Invalid JSON")?;
    if !parameters.is_object() {
        return Err("RPC parameters must be an object".into());
    }
    if method == "list_peers" {
        return list_peers();
    }
    let _rpc = RPC.lock().unwrap();
    let events = STATE
        .lock()
        .unwrap()
        .as_ref()
        .map(|bridge| bridge.events.clone())
        .ok_or("Bridge is not initialized")?;
    let response = match method {
        "get_service_status" => {
            parse::<EmptyRequest>(parameters)?;
            encode(service::status()?)
        }
        "control_service" => {
            let ServiceControl { action } = parse(parameters)?;
            Ok(json!({"ok": true, "state": service::control(action)?}))
        }
        "set_clipboard" => {
            let ClipboardPush {
                session_handle,
                text,
            } = parse(parameters)?;
            session::get(session_handle)
                .map_err(|_| "Unknown session")?
                .set_clipboard(text)
                .map_err(|_| "Clipboard is unavailable for this session")?;
            Ok(json!({"ok": true}))
        }
        "get_server_config" => encode(ServerConfig::get()),
        "set_server_config" => encode(parse::<ServerConfig>(parameters)?.save()?),
        "bootstrap_server" => {
            api::bootstrap_server(&parse::<BootstrapServer>(parameters)?.server_url)
        }
        "set_stream_preset" => {
            let StreamPreset { preset, target } = parse(parameters)?;
            let target_fps = session::set_stream_preset(
                &preset,
                target.peer_id.as_deref(),
                target.session_handle,
            )?;
            Ok(json!({"ok": true, "preset": preset, "target_fps": target_fps}))
        }
        "set_preferred_codec" => {
            let PreferredCodec { codec, target } = parse(parameters)?;
            session::set_preferred_codec(&codec, target.peer_id.as_deref(), target.session_handle)?;
            Ok(json!({"ok": true, "codec": codec}))
        }
        "set_transport_mode" => {
            let TransportPreference { mode, target } = parse(parameters)?;
            session::update_stream_settings(
                target.peer_id.as_deref(), target.session_handle,
                &[(OPTION_KFR_TRANSPORT_MODE, mode.as_str())],
                |settings| settings.mode = mode,
            )?;
            Ok(json!({"ok": true, "mode": mode}))
        }
        "get_transport_mode" => {
            let _: EmptyRequest = parse(parameters)?;
            let mode = TransportMode::from_option(&Config::get_option(OPTION_KFR_TRANSPORT_MODE))?;
            let interfaces = usb_wired::enumerate()
                .map_err(|error| format!("Could not enumerate USB network interfaces ({error})"))?;
            Ok(json!({"mode": mode, "usb_interfaces": interfaces}))
        }
        "set_stream_bitrate" => {
            let BitratePreference { bitrate_mbps, chroma_444, target } = parse(parameters)?;
            let value = bitrate_mbps.to_string();
            let chroma = if chroma_444 { "Y" } else { "N" };
            let bitrate = parse_bitrate(&value, chroma)?;
            session::update_stream_settings(
                target.peer_id.as_deref(), target.session_handle,
                &[(OPTION_KFR_STREAM_BITRATE_MBPS, &value), (OPTION_KFR_CHROMA_444, chroma)],
                |settings| settings.bitrate = bitrate,
            )?;
            Ok(json!({"ok": true, "bitrate_mbps": bitrate.bitrate_mbps, "chroma_444": bitrate.chroma_444}))
        }
        "get_stream_bitrate" => {
            let _: EmptyRequest = parse(parameters)?;
            let bitrate = parse_bitrate(
                &Config::get_option(OPTION_KFR_STREAM_BITRATE_MBPS),
                &Config::get_option(OPTION_KFR_CHROMA_444),
            )?;
            Ok(json!({"bitrate_mbps": bitrate.bitrate_mbps, "chroma_444": bitrate.chroma_444}))
        }
        "get_local_identity" => {
            let device_id = Config::get_id();
            Ok(json!({
                "formatted_id": format_device_id(&device_id),
                "device_id": device_id,
                "one_time_password": service::temporary_password(false)?,
                "online_state": config::online_state(),
                "account_username": api::current_account(),
            }))
        }
        "refresh_one_time_password" => {
            Ok(json!({"one_time_password": service::temporary_password(true)?}))
        }
        "get_permanent_password_status" => Ok(json!({
            "has_password": Config::has_permanent_password(),
            "verification_method": VerificationMethod::configured().as_str(),
            "allow_same_account": api::allow_same_account(),
        })),
        "get_remote_assist_enabled" => {
            parse::<EmptyRequest>(parameters)?;
            Ok(json!({"enabled": Config::get_option(OPTION_KFR_REMOTE_ASSIST) != "N"}))
        }
        "set_remote_assist_enabled" => {
            let EnabledRequest { enabled } = parse(parameters)?;
            save_option(OPTION_KFR_REMOTE_ASSIST, if enabled { "Y" } else { "N" })?;
            service::notify_reload()?;
            Ok(json!({"ok": true, "enabled": enabled}))
        }
        "get_auto_lock_on_disconnect" => {
            parse::<EmptyRequest>(parameters)?;
            Ok(json!({"enabled": Config::get_option(OPTION_KFR_AUTO_LOCK_ON_DISCONNECT) == "Y"}))
        }
        "set_auto_lock_on_disconnect" => {
            let EnabledRequest { enabled } = parse(parameters)?;
            save_option(OPTION_KFR_AUTO_LOCK_ON_DISCONNECT, if enabled { "Y" } else { "N" })?;
            service::notify_reload()?;
            Ok(json!({"ok": true, "enabled": enabled}))
        }
        "clear_permanent_password" => {
            parse::<EmptyRequest>(parameters)?;
            let (preset, salt) = Config::get_preset_password_storage_and_salt();
            if preset_permanent_password_storage_is_usable_for_auth(&preset, &salt) {
                return Err("Permanent password is managed by configuration".into());
            }
            if !Config::set_permanent_password("") {
                return Err("Could not clear permanent password".into());
            }
            service::notify_reload()?;
            Ok(json!({"ok": true, "has_password": false}))
        }
        "set_approve_mode" => {
            let ApproveMode { verification_method } = parse(parameters)?;
            let method = verification_method.as_str();
            save_option(VERIFICATION_METHOD, method)?;
            service::notify_reload()?;
            Ok(json!({"ok": true, "verification_method": method}))
        }
        "list_audio_devices" => {
            parse::<EmptyRequest>(parameters)?;
            let devices = audio_devices()?;
            let selected = Config::get_option(audio_service::AUDIO_INPUT_OPTION);
            let selected = if selected.is_empty() {
                "default".to_owned()
            } else {
                format!("input:{selected}")
            };
            Ok(json!({"devices": devices, "selected": selected}))
        }
        "set_audio_device" => {
            let AudioDeviceSelection { device_id } = parse(parameters)?;
            let name = if device_id == "default" {
                ""
            } else {
                let name = device_id.strip_prefix("input:").ok_or("Unknown audio device")?;
                if !audio_devices()?.iter().any(|device| device.id == device_id) {
                    return Err("Unknown audio device".into());
                }
                name
            };
            save_option(audio_service::AUDIO_INPUT_OPTION, name)?;
            audio_service::restart();
            service::notify_reload()?;
            Ok(json!({"ok": true, "selected": device_id}))
        }
        "set_allow_same_account" => {
            let enabled = parameters
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or("enabled boolean is required")?;
            let saved = api::set_allow_same_account(enabled)?;
            service::notify_reload()?;
            Ok(json!({"ok": true, "allow_same_account": saved}))
        }
        "set_permanent_password" => {
            if parameters
                .get("verification_method")
                .is_some_and(Value::is_null)
            {
                return Err("Invalid verification method".into());
            }
            let PermanentPassword {
                password,
                verification_method,
            } = parse(parameters)?;
            if password.len() > 1024 || password.contains('\0') {
                return Err("Invalid permanent password".into());
            }
            if let Some(method) = verification_method {
                let locked = OVERWRITE_SETTINGS
                    .read()
                    .unwrap()
                    .contains_key(VERIFICATION_METHOD);
                if locked && VerificationMethod::configured().as_str() != method.as_str() {
                    return Err("Verification method is locked".into());
                }
            }
            if !Config::set_permanent_password(&password) {
                return Err("Could not save permanent password".into());
            }
            if let Some(method) = verification_method {
                Config::update_options(&[(VERIFICATION_METHOD, method.as_str())])
                    .map_err(|_| "Password saved, but could not save verification method")?;
                if VerificationMethod::configured().as_str() != method.as_str() {
                    return Err("Password saved, but could not save verification method".into());
                }
            }
            service::notify_reload()?;
            Ok(json!({"ok": true}))
        }
        "set_peer_alias" => {
            let PeerAlias { id, alias } = parse(parameters)?;
            validate_peer(&id)?;
            if alias.len() > 256 || alias.contains('\0') {
                return Err("Invalid peer alias".into());
            }
            let key = format!("kfr-peer-alias-{id}");
            let alias = serde_json::to_string(alias.trim()).map_err(|_| "Invalid peer alias")?;
            update_peers(|options, _| {
                options.insert(key, alias);
            })
        }
        "set_peer_favorite" => {
            let PeerFavorite { id, favorite } = parse(parameters)?;
            validate_peer(&id)?;
            update_peers(|_, favorites| {
                favorites.retain(|peer| peer != &id);
                if favorite {
                    favorites.push(id);
                }
            })
        }
        "remove_peer" => {
            let PeerId { id } = parse(parameters)?;
            validate_peer(&id)?;
            PeerConfig::remove_checked(&id).map_err(|_| "Could not remove peer")?;
            update_peers(|options, favorites| {
                options.remove(&format!("kfr-peer-alias-{id}"));
                options.insert(format!("kfr-peer-hidden-{id}"), "Y".to_owned());
                favorites.retain(|peer| peer != &id);
            })
        }
        "api_login" => api::login(parse(parameters)?),
        "api_logout" | "logout" => api::logout(),
        "get_diagnostic_logs" => Ok(crate::diagnostics::snapshot_json()),
        _ => Err("Unknown RPC method".into()),
    };
    if response.is_ok()
        && matches!(
            method,
            "set_peer_alias"
                | "set_peer_favorite"
                | "remove_peer"
                | "api_login"
                | "api_logout"
                | "logout"
        )
    {
        events.emit(json!({"type": "peers_changed"}));
    }
    response
}

fn list_peers() -> Response {
    let (runtime, online, events) = {
        let state = STATE.lock().unwrap();
        let bridge = state.as_ref().ok_or("Bridge is not initialized")?;
        (
            bridge.runtime.handle().clone(),
            bridge.online_peers.clone(),
            bridge.events.clone(),
        )
    };
    let self_id = Config::get_id();
    let mut peers = BTreeMap::new();
    for peer in api::address_book()? {
        if peer.id == self_id {
            continue;
        }
        if validate_peer(&peer.id).is_ok()
            && LocalConfig::get_option(&format!("kfr-peer-hidden-{}", peer.id)).is_empty()
        {
            let alias = if peer.alias.trim().is_empty() {
                peer.hostname
            } else {
                peer.alias
            };
            peers.insert(
                peer.id.clone(),
                Peer {
                    id: peer.id,
                    alias,
                    platform: peer.platform,
                    ..Peer::default()
                },
            );
        }
    }
    let lan_online = librustdesk::lan::online_peer_ids();
    for lan_peer in LanPeers::load().peers {
        if lan_peer.id == self_id || validate_peer(&lan_peer.id).is_err() {
            continue;
        }
        if !LocalConfig::get_option(&format!("kfr-peer-hidden-{}", lan_peer.id)).is_empty() {
            continue;
        }
        let online = lan_online.contains(&lan_peer.id);
        let entry = peers.entry(lan_peer.id.clone()).or_insert_with(|| Peer {
            id: lan_peer.id,
            alias: lan_peer.hostname.clone(),
            platform: lan_peer.platform.clone(),
            online,
            ..Peer::default()
        });
        if entry.alias.trim().is_empty() && !lan_peer.hostname.trim().is_empty() {
            entry.alias = lan_peer.hostname;
        }
        if entry.platform.trim().is_empty() && !lan_peer.platform.trim().is_empty() {
            entry.platform = lan_peer.platform;
        }
        entry.online |= online;
    }
    for (id, _, config) in PeerConfig::peers(None) {
        if id == self_id || validate_peer(&id).is_err() {
            continue;
        }
        let peer = peers.entry(id.clone()).or_insert_with(|| Peer {
            id,
            ..Peer::default()
        });
        if let Some(alias) = config.options.get("alias") {
            peer.alias.clone_from(alias);
        }
        if !config.info.platform.is_empty() {
            peer.platform = config.info.platform;
        }
    }
    let favorites: HashSet<_> = LocalConfig::get_fav().into_iter().collect();
    for id in &favorites {
        if id == &self_id || validate_peer(id).is_err() {
            continue;
        }
        peers.entry(id.clone()).or_insert_with(|| Peer {
            id: id.clone(),
            ..Peer::default()
        });
    }
    {
        let online = online.read().unwrap();
        for peer in peers.values_mut() {
            peer.favorite = favorites.contains(&peer.id);
            peer.online |= online.contains(&peer.id);
            let alias = LocalConfig::get_option(&format!("kfr-peer-alias-{}", peer.id));
            if let Ok(alias) = serde_json::from_str(&alias) {
                peer.alias = alias;
            }
        }
    }
    let _ = std::thread::Builder::new()
        .name("kfr-lan-discover".to_owned())
        .spawn(|| {
            if let Err(err) = librustdesk::lan::discover() {
                hbb_common::log::debug!("LAN discovery refresh failed: {err}");
            }
        });
    if !peers.is_empty() {
        let ids = peers.keys().cloned().collect();
        runtime.spawn(peer_online::query_online_states(ids, move |on, off| {
            let mut online = online.write().unwrap();
            let added = on
                .into_iter()
                .filter(|id| online.insert(id.clone()))
                .count();
            let removed = off.into_iter().filter(|id| online.remove(id)).count();
            if added + removed != 0 {
                events.emit(json!({"type": "peers_changed"}));
            }
        }));
    }
    let peers: Vec<_> = peers
        .into_values()
        .map(|mut peer| {
            peer.formatted_id = format_device_id(&peer.id);
            let alias = peer.alias.trim();
            peer.display_name = if alias.is_empty() {
                peer.formatted_id.clone()
            } else {
                alias.to_owned()
            };
            peer
        })
        .collect();
    Ok(json!({"peers": peers}))
}

#[derive(Serialize)]
struct AudioDevice {
    id: String,
    name: String,
    is_default: bool,
}

fn audio_devices() -> Result<Vec<AudioDevice>, String> {
    let mut devices = vec![AudioDevice {
        id: "default".to_owned(),
        name: "System Default".to_owned(),
        is_default: true,
    }];
    devices.extend(
        audio_service::input_devices()
            .map_err(|error| error.to_string())?
            .into_iter()
            .map(|(id, name)| AudioDevice {
                id: format!("input:{id}"),
                name,
                is_default: false,
            }),
    );
    Ok(devices)
}

fn save_option(key: &str, value: &str) -> Result<(), String> {
    if OVERWRITE_SETTINGS.read().unwrap().contains_key(key) {
        return if Config::get_option(key) == value {
            Ok(())
        } else {
            Err(format!("{key} is locked"))
        };
    }
    Config::update_options(&[(key, value)]).map_err(|error| error.to_string())?;
    if Config::get_option(key) != value {
        return Err(format!("Could not save {key}"));
    }
    Ok(())
}

fn update_peers(
    update: impl FnOnce(&mut std::collections::HashMap<String, String>, &mut Vec<String>),
) -> Response {
    LocalConfig::update_options(update).map_err(|_| "Could not save peers")?;
    Ok(json!({"ok": true}))
}

pub(crate) fn format_device_id(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "—".to_owned();
    }
    let digits = trimmed.replace(' ', "");
    if digits.len() < 6 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return trimmed.to_owned();
    }

    let mut formatted = String::with_capacity(digits.len() + (digits.len() - 1) / 3);
    for (index, digit) in digits.bytes().enumerate() {
        if index > 0 && index % 3 == 0 {
            formatted.push(' ');
        }
        formatted.push(char::from(digit));
    }
    formatted
}

pub(crate) fn validate_peer(id: &str) -> Result<(), &'static str> {
    if id.is_empty()
        || id == "0"
        || id.len() > 128
        || matches!(id, "." | "..")
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
        || id.starts_with("base64_")
        || id.ends_with('.')
    {
        return Err("Invalid peer ID");
    }
    Ok(())
}

fn parse<T: DeserializeOwned>(parameters: Value) -> Result<T, &'static str> {
    serde_json::from_value(parameters).map_err(|_| "Invalid RPC parameters")
}

fn encode(value: impl Serialize) -> Response {
    serde_json::to_value(value).map_err(|_| "Could not encode RPC result".into())
}

#[cfg(test)]
pub(crate) fn verify_multi_protocol_rpcs() {
    assert_eq!(call("get_transport_mode", "{}").unwrap()["mode"], "auto");
    assert_eq!(call("set_transport_mode", r#"{"mode":"usb_wired"}"#).unwrap(),
        json!({"ok":true, "mode":"usb_wired"}));
    assert_eq!(call("get_transport_mode", "{}").unwrap()["mode"], "usb_wired");
    assert!(call("get_transport_mode", "{}").unwrap()["usb_interfaces"].is_array());
    assert!(call("set_transport_mode", r#"{"mode":"unsupported"}"#).is_err());
    call("set_transport_mode", r#"{"mode":"auto"}"#).unwrap();
    assert_eq!(call("get_stream_bitrate", "{}").unwrap(), json!({"bitrate_mbps":0, "chroma_444":false}));
    for bitrate in [-1, 1, 4, 501] {
        let error = call("set_stream_bitrate", &json!({"bitrate_mbps":bitrate}).to_string()).unwrap_err();
        assert!(error.contains("5 through 500"));
    }
    assert_eq!(call("set_stream_bitrate", r#"{"bitrate_mbps":500,"chroma_444":true}"#).unwrap(),
        json!({"ok":true, "bitrate_mbps":500, "chroma_444":true}));
    assert_eq!(call("get_stream_bitrate", "{}").unwrap(), json!({"bitrate_mbps":500, "chroma_444":true}));
    assert_eq!(call("set_stream_bitrate", r#"{"bitrate_mbps":0}"#).unwrap(),
        json!({"ok":true, "bitrate_mbps":0, "chroma_444":false}));
}

#[cfg(test)]
pub(crate) fn verify_auto_lock_rpcs() {
    use hbb_common::config::{Config2, load_path};

    assert_eq!(call("get_auto_lock_on_disconnect", "{}").unwrap(), json!({"enabled": false}));
    for enabled in [true, false] {
        let params = json!({"enabled": enabled});
        assert_eq!(
            call("set_auto_lock_on_disconnect", &params.to_string()).unwrap(),
            json!({"ok": true, "enabled": enabled}),
        );
        assert_eq!(call("get_auto_lock_on_disconnect", "{}").unwrap(), params);
        let stored: Config2 = load_path(Config2::file());
        assert_eq!(
            stored.options["kfr-auto-lock-on-disconnect"],
            if enabled { "Y" } else { "N" },
        );
    }
    for invalid in ["{}", r#"{"enabled":"true"}"#, r#"{"enabled":1}"#, r#"{"enabled":true,"extra":0}"#] {
        assert_eq!(call("set_auto_lock_on_disconnect", invalid).unwrap_err(), "Invalid RPC parameters");
    }
    assert_eq!(
        call("get_auto_lock_on_disconnect", r#"{"enabled":true}"#).unwrap_err(),
        "Invalid RPC parameters",
    );
    assert_eq!(call("get_auto_lock_on_disconnect", "{}").unwrap(), json!({"enabled": false}));
}
