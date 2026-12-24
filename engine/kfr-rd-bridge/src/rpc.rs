use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use base::config::keys::{
    OPTION_KFR_AUTO_LOCK_ON_DISCONNECT, OPTION_KFR_CHROMA_444, OPTION_KFR_REMOTE_ASSIST,
    OPTION_KFR_STREAM_BITRATE_MBPS, OPTION_KFR_TRANSPORT_MODE,
};
use hbb_common::{
    base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD},
    config::{Config, OVERWRITE_SETTINGS, preset_permanent_password_storage_is_usable_for_auth},
};
use librustdesk::audio_service;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{
    api,
    assembly::{Assembly, PreferredEngine, installer},
    config::{
        self, OPTION_KFR_APOLLO_ENABLED, OPTION_KFR_APOLLO_VIRTUAL_DISPLAY, RPC, STATE,
        ServerConfig,
    },
    multiproto::{TransportMode, doctor, settings::parse_bitrate, usb_wired},
    service::{self, Action},
    session,
};

type Response = Result<Value, String>;

mod peers;

pub(crate) use peers::{format_device_id, validate_peer};

const VERIFICATION_METHOD: &str = "verification-method";
static ASSEMBLY_INSTALLING: AtomicBool = AtomicBool::new(false);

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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClipboardImagePush {
    session_handle: u64,
    png_base64: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WakeOnLanRequest {
    mac: String,
    #[serde(default)]
    broadcast_ip: Option<String>,
    #[serde(default)]
    port: Option<u16>,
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

pub(crate) fn call(method: &str, parameters: &str) -> Response {
    let max_param_bytes = if method == "set_clipboard_image" {
        8 * 1024 * 1024
    } else {
        64 * 1024
    };
    if parameters.len() > max_param_bytes {
        return Err("RPC parameters are too large".into());
    }
    let parameters: Value = serde_json::from_str(parameters).map_err(|_| "Invalid JSON")?;
    if !parameters.is_object() {
        return Err("RPC parameters must be an object".into());
    }
    match method {
        "list_peers" => return peers::list_peers(),
        "diagnose_network" => {
            parse::<EmptyRequest>(parameters)?;
            return doctor::run();
        }
        "install_assembly_components" => {
            parse::<EmptyRequest>(parameters)?;
            return install_assembly_components();
        }
        _ => {}
    }
    let _rpc = RPC.lock().unwrap();
    let events = STATE
        .lock()
        .unwrap()
        .as_ref()
        .map(|bridge| bridge.events.clone())
        .ok_or("Bridge is not initialized")?;
    let response = match method {
        "get_assembly_status" => {
            parse::<EmptyRequest>(parameters)?;
            let assembly = STATE.lock().map_err(|_| "Bridge is unavailable")?.as_ref()
                .ok_or("Bridge is not initialized")?.assembly.clone();
            let mut assembly = assembly.lock().map_err(|_| "Assembly is unavailable")?;
            Ok(assembly_status(&mut assembly))
        }
        "get_preferred_engine" => {
            parse::<EmptyRequest>(parameters)?;
            Ok(json!({"engine": PreferredEngine::get()}))
        }
        "set_preferred_engine" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Preference { engine: PreferredEngine }
            let Preference { engine } = parse(parameters)?;
            engine.save()?;
            Ok(json!({"ok": true, "engine": engine}))
        }
        "send_gamepad_event" => {
            let mut parameters = parameters;
            let handle = parameters.as_object_mut().and_then(|args| args.remove("session_handle"))
                .and_then(|value| value.as_u64()).ok_or("Invalid session handle")?;
            let event = parse::<kfr_moonlight::GamepadEvent>(parameters)?;
            session::get(handle).map_err(|_| "Unknown session")?.send_gamepad(event)
                .map_err(|_| "Gamepad input requires an active Apollo/Moonlight control session")?;
            Ok(json!({"ok": true}))
        }
        "set_apollo_host_enabled" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct ApolloEnabled {
                enabled: bool,
                #[serde(default)]
                virtual_display: bool,
            }
            let ApolloEnabled { enabled, virtual_display } = parse(parameters)?;
            let assembly = STATE.lock().unwrap().as_ref()
                .ok_or("Bridge is not initialized")?.assembly.clone();
            let mut assembly = assembly.lock().unwrap();
            assembly.apollo.set_enabled(enabled, virtual_display).map_err(|error| error.to_string())?;
            Config::update_options(&[
                (OPTION_KFR_APOLLO_ENABLED, if enabled { "Y" } else { "N" }),
                (
                    OPTION_KFR_APOLLO_VIRTUAL_DISPLAY,
                    if virtual_display { "Y" } else { "N" },
                ),
            ])
            .map_err(|_| "Could not persist Apollo host preference")?;
            Ok(json!({"ok": true, "apollo": assembly.apollo.status()}))
        }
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
        "set_clipboard_image" => {
            const MAX_IMAGE_BYTES: usize = 6 * 1024 * 1024;
            let ClipboardImagePush {
                session_handle,
                png_base64,
            } = parse(parameters)?;
            let png_bytes = BASE64_STANDARD
                .decode(png_base64.trim())
                .map_err(|_| "Invalid PNG base64 payload")?;
            if png_bytes.is_empty() || png_bytes.len() > MAX_IMAGE_BYTES {
                return Err("Clipboard image exceeds 6 MiB limit or is empty".into());
            }
            session::get(session_handle)
                .map_err(|_| "Unknown session")?
                .set_clipboard_image(png_bytes)
                .map_err(|_| "Clipboard is unavailable for this session")?;
            Ok(json!({"ok": true}))
        }
        "send_wol" => {
            let WakeOnLanRequest {
                mac,
                broadcast_ip,
                port,
            } = parse(parameters)?;
            let mac_bytes = parse_mac_address(&mac)?;
            let ip: std::net::Ipv4Addr = match broadcast_ip.as_deref() {
                Some(raw) if !raw.trim().is_empty() => raw
                    .trim()
                    .parse()
                    .map_err(|_| "Invalid broadcast IPv4 address")?,
                _ => std::net::Ipv4Addr::BROADCAST,
            };
            let port = port.filter(|value| *value > 0).unwrap_or(9);
            send_wol_packet(mac_bytes, ip, port)?;
            Ok(json!({"ok": true, "target": format!("{ip}:{port}")}))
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
        "set_peer_alias" => peers::set_alias(parameters),
        "set_peer_favorite" => peers::set_favorite(parameters),
        "remove_peer" => peers::remove(parameters),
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

fn assembly_status(assembly: &mut Assembly) -> Value {
    let peer_caps = crate::multiproto::ws_signal_client::process_client()
        .map_or_else(Default::default, |client| client.peer_caps());
    json!({
        "easytier": assembly.easytier.status(),
        "apollo": assembly.apollo.status(),
        "peer_caps": peer_caps,
        "moonlight_available": !kfr_moonlight::launch_url_query_parameters().is_empty(),
        "preferred_engine": PreferredEngine::get(),
    })
}

fn install_assembly_components() -> Response {
    if ASSEMBLY_INSTALLING.swap(true, Ordering::AcqRel) {
        return Err("组件正在下载或安装，请等待完成。".into());
    }
    struct InstallGuard;
    impl Drop for InstallGuard {
        fn drop(&mut self) {
            ASSEMBLY_INSTALLING.store(false, Ordering::Release);
        }
    }
    let _install = InstallGuard;
    let unavailable = "连接组件已关闭，请重新打开应用后重试。";
    let (shared, events) = {
        let state = STATE.lock().map_err(|_| unavailable)?;
        let bridge = state.as_ref().ok_or(unavailable)?;
        (bridge.assembly.clone(), bridge.events.clone())
    };
    let missing = {
        let mut assembly = shared.lock().map_err(|_| unavailable)?;
        assembly.easytier.refresh_binary();
        assembly.apollo.refresh_binary();
        (!assembly.easytier.status().available, !assembly.apollo.status().available)
    };
    let progress = |stage: &str, progress: u8, message: &str| {
        events.emit(json!({
            "type": "assembly_install_progress", "stage": stage, "progress": progress, "message": message,
        }));
    };
    let installed = installer::install_missing(missing.0, missing.1, progress);
    {
        let state = STATE.lock().map_err(|_| unavailable)?;
        if !state.as_ref().is_some_and(|bridge| Arc::ptr_eq(&bridge.assembly, &shared)) {
            return Err(unavailable.into());
        }
    }
    let status = {
        let mut assembly = shared.lock().map_err(|_| unavailable)?;
        assembly.easytier.refresh_binary();
        assembly.apollo.refresh_binary();
        installed?;
        if !assembly.easytier.status().available || !assembly.apollo.status().available {
            return Err("无法找到已安装的组件，请检查自定义组件路径后重试。".into());
        }
        assembly.resume_mesh().map_err(|_| "EasyTier 无法启动，请检查系统权限后重试。")?;
        assembly_status(&mut assembly)
    };
    progress("complete", 100, "组件已就绪");
    Ok(status)
}

fn parse<T: DeserializeOwned>(parameters: Value) -> Result<T, &'static str> {
    serde_json::from_value(parameters).map_err(|_| "Invalid RPC parameters")
}

fn parse_mac_address(raw: &str) -> Result<[u8; 6], String> {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|ch| *ch != ':' && *ch != '-' && *ch != '.')
        .collect();
    if cleaned.len() != 12 {
        return Err("MAC address must contain 6 hexadecimal bytes".into());
    }
    let mut mac = [0u8; 6];
    for (index, slot) in mac.iter_mut().enumerate() {
        let pair = &cleaned[index * 2..index * 2 + 2];
        *slot = u8::from_str_radix(pair, 16)
            .map_err(|_| "MAC address contains non-hexadecimal characters")?;
    }
    Ok(mac)
}

fn send_wol_packet(mac: [u8; 6], broadcast: std::net::Ipv4Addr, port: u16) -> Result<(), String> {
    let mut packet = [0u8; 102];
    packet[..6].fill(0xFF);
    for chunk in packet[6..].chunks_exact_mut(6) {
        chunk.copy_from_slice(&mac);
    }
    let socket = std::net::UdpSocket::bind((std::net::Ipv4Addr::UNSPECIFIED, 0))
        .map_err(|error| format!("Could not open UDP socket for Wake-on-LAN ({error})"))?;
    socket
        .set_broadcast(true)
        .map_err(|error| format!("Could not enable UDP broadcast ({error})"))?;
    socket
        .send_to(&packet, (broadcast, port))
        .map_err(|error| format!("Could not send Wake-on-LAN packet ({error})"))?;
    Ok(())
}

fn encode(value: impl Serialize) -> Response {
    serde_json::to_value(value).map_err(|_| "Could not encode RPC result".into())
}

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::{verify_auto_lock_rpcs, verify_multi_protocol_rpcs};
