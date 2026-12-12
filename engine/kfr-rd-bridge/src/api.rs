#[cfg(target_os = "macos")]
use std::sync::OnceLock;
use std::{error::Error, net::IpAddr, time::Duration};

use hbb_common::config::{Ab, AbEntry, AbPeer, Config, LocalConfig};
use hbb_common::{base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD}, sha2::{Digest, Sha256}};
use librustdesk::embedded_cm::{self, ALLOW_SAME_ACCOUNT_OPTION, SessionCredential, TrustTicket};
use reqwest::{
    StatusCode, Url,
    blocking::{Client, RequestBuilder, Response},
    redirect::Policy,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::config::ServerConfig;

const TIMEOUT: Duration = Duration::from_secs(8);
const TOKEN: &str = "access_token";
const ACCOUNT_SERVER: &str = "kfr-account-server";
const ACCOUNT_ID_SERVER: &str = "kfr-account-id-server";
const ACCOUNT_USERNAME: &str = "kfr-account-username";
const ACCOUNT_AB_GUID: &str = "kfr-account-ab-guid";
const USER_INFO: &str = "user_info";
const RESPONSE_ERROR: &str = "Invalid RustDesk API response";

#[derive(Deserialize)]
pub(crate) struct BootstrapResponse {
    pub(crate) api_url: String,
    pub(crate) id_server: String,
    pub(crate) relay_server: String,
    pub(crate) public_key: String,
    pub(crate) stun_addr: Option<String>,
    pub(crate) signal_ws_url: Option<String>,
    pub(crate) udp_relay_addr: Option<String>,
    pub(crate) access_code: Option<String>,
    #[allow(dead_code)]
    pub(crate) derp_ws_url: Option<String>,
    pub(crate) allow_register: Option<bool>,
    pub(crate) server_version: Option<String>,
}

pub(crate) fn parse_bootstrap_response(body: &str) -> Result<BootstrapResponse, &'static str> {
    let mut response: BootstrapResponse = serde_json::from_str(body).map_err(|_| RESPONSE_ERROR)?;
    for value in [
        &response.api_url,
        &response.id_server,
        &response.relay_server,
        &response.public_key,
    ] {
        if value.trim().is_empty() || value.contains('\0') || value.len() > 4096 {
            return Err("Invalid bootstrap server configuration");
        }
    }
    response.api_url = bootstrap_url(&response.api_url)?
        .as_str()
        .trim_end_matches('/')
        .to_owned();
    Ok(response)
}

pub(crate) fn bootstrap_server(server_url: &str) -> Result<Value, String> {
    let (server, fingerprint) = bootstrap_endpoint(server_url.trim())?;
    let code_origin = fingerprint.as_ref().map(|_| server.origin());
    let body = json_response(
        http_client_for(&server)?.get(server),
        &[],
    )?;
    let response = parse_bootstrap_response(&body.to_string())?;
    if let Some(fingerprint) = fingerprint
        && format!("{:x}", Sha256::digest(response.public_key.as_bytes())) != fingerprint
    {
        return Err("Bootstrap public key does not match the access code".into());
    }
    if let Some(origin) = code_origin
        && bootstrap_url(&response.api_url)?.origin() != origin
    {
        return Err("Bootstrap API origin does not match the access code".into());
    }
    let saved = ServerConfig {
        id_server: response.id_server,
        relay_server: response.relay_server,
        api_server: response.api_url,
        key: response.public_key,
        signal_ws_url: response.signal_ws_url.unwrap_or_default(),
        udp_relay_addr: response.udp_relay_addr.unwrap_or_default(),
        stun_addr: response.stun_addr.unwrap_or_default(),
        access_code: response.access_code.unwrap_or_else(|| {
            if server_url.trim_start().starts_with("kfr://") { server_url.trim().into() } else { String::new() }
        }),
    }
    .save()?;
    let mut result = serde_json::to_value(saved).map_err(|_| RESPONSE_ERROR)?;
    if let Some(allow_register) = response.allow_register {
        result["allow_register"] = json!(allow_register);
    }
    if let Some(server_version) = response.server_version {
        result["server_version"] = json!(server_version);
    }
    Ok(result)
}

fn bootstrap_endpoint(input: &str) -> Result<(Url, Option<String>), &'static str> {
    const BOOTSTRAP_PATH: &str = "/api/v1/bootstrap";
    if let Some(encoded) = input.strip_prefix("kfr://") {
        #[derive(Deserialize)]
        struct AccessCode {
            u: String,
            fp: String,
        }
        if encoded.len() > 4096 {
            return Err("Invalid server access code");
        }
        let payload = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| "Invalid server access code")?;
        let code: AccessCode = serde_json::from_slice(&payload).map_err(|_| "Invalid server access code")?;
        let url = bootstrap_url(&code.u)?;
        if code.fp.len() != 64 || !code.fp.bytes().all(|byte| byte.is_ascii_hexdigit())
            || !url.path().ends_with(BOOTSTRAP_PATH)
        {
            return Err("Invalid server access code");
        }
        return Ok((url, Some(code.fp.to_ascii_lowercase())));
    }
    let url = bootstrap_url(input)?;
    if url.path().ends_with(BOOTSTRAP_PATH) {
        Ok((url, None))
    } else {
        Ok((endpoint(&url, BOOTSTRAP_PATH), None))
    }
}

fn bootstrap_url(server: &str) -> Result<Url, &'static str> {
    let server = server.trim();
    if !server.starts_with("https://") && !server.starts_with("http://") {
        return Err("Server URL must start with https:// or http://");
    }
    parse_server(server)
}

fn allows_trust_ticket_api(server: &Url) -> bool {
    matches!(server.scheme(), "https" | "http")
}

#[derive(Deserialize)]
pub(crate) struct Credentials {
    username: String,
    password: String,
    totp_code: Option<String>,
}

pub(crate) fn login(credentials: Credentials) -> Result<Value, String> {
    if credentials.username.trim().is_empty() || credentials.password.is_empty() {
        return Err("Username and password are required".into());
    }
    let server = server_url()?;
    let client = http_client_for(&server)?;
    let identity = identity();
    let mut device_info = serde_json::from_str::<Value>(&librustdesk::get_login_device_info_json())
        .map_err(|_| RESPONSE_ERROR)?;
    device_info["name"] = json!(friendly_device_name(device_info["name"].as_str()));
    let mut request = json!({
        "username": credentials.username,
        "password": credentials.password,
        "id": identity["id"],
        "uuid": identity["uuid"],
        "type": "account",
        "autoLogin": true,
        "deviceInfo": device_info,
    });
    let secrets = [
        credentials.password.as_str(),
        credentials.totp_code.as_deref().unwrap_or(""),
    ];
    let (mut status, mut response) = json_response_with_status(
        client.post(endpoint(&server, "/api/login")).json(&request),
        &secrets,
    )?;
    if requires_totp(&response) {
        let code = credentials
            .totp_code
            .as_deref()
            .filter(|code| !code.is_empty())
            .ok_or_else(|| {
                format!("RustDesk API HTTP {status}: Two-factor authentication (TOTP) required")
            })?;
        request["type"] = json!("tfa_code");
        request["tfaCode"] = json!(code);
        if let Some(secret) = response.get("secret") {
            request["secret"] = secret.clone();
        }
        let secrets = [
            secrets[0],
            secrets[1],
            request["secret"].as_str().unwrap_or(""),
        ];
        (status, response) = json_response_with_status(
            client.post(endpoint(&server, "/api/login")).json(&request),
            &secrets,
        )?;
        if requires_totp(&response) {
            return Err(format!(
                "RustDesk API HTTP {status}: Two-factor authentication code was not accepted"
            ));
        }
    }
    let token = response["access_token"]
        .as_str()
        .filter(|token| !token.is_empty())
        .ok_or_else(|| {
            let secrets = [
                secrets[0],
                secrets[1],
                request["secret"].as_str().unwrap_or(""),
            ];
            response_error(status, &response, &secrets)
        })?;
    let id_server = ServerConfig::get().id_server;
    LocalConfig::update_options(|options, _| {
        options.insert(TOKEN.to_owned(), token.to_owned());
        options.insert(ACCOUNT_SERVER.to_owned(), server.to_string());
        options.insert(ACCOUNT_ID_SERVER.to_owned(), id_server);
        options.insert(
            ACCOUNT_USERNAME.to_owned(),
            credentials.username.trim().to_owned(),
        );
        options.insert(USER_INFO.to_owned(), response["user"].to_string());
        options.remove(ACCOUNT_AB_GUID);
    })
    .map_err(|_| "Could not save RustDesk account")?;
    sync_same_account_secret()?;
    crate::service::notify_reload()?;
    sync_self_device_if_logged_in();
    crate::multiproto::ws_signal_client::refresh();
    Ok(json!({"access_token": token}))
}

pub(crate) fn current_account() -> Option<String> {
    signed_in_server()?;
    let saved = LocalConfig::get_option(ACCOUNT_USERNAME);
    if !saved.trim().is_empty() {
        return Some(saved);
    }
    let user_info = LocalConfig::get_option(USER_INFO);
    let parsed: Value = serde_json::from_str(&user_info).ok()?;
    parsed["name"]
        .as_str()
        .or_else(|| parsed["username"].as_str())
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned)
}

pub(crate) fn sync_self_device_if_logged_in() {
    let Some((server, token)) = signed_in_server() else {
        return;
    };
    if let Ok(client) = http_client_for(&server) {
        if let Err(reason) = backfill_user_id(&client, &server, &token) {
            hbb_common::log::warn!("same-account user_id backfill: {reason}");
        }
        register_self_device(&client, &server, &token);
    }
}

fn account_user_id(user: &Value) -> Option<&str> {
    ["id", "user_id"].iter().find_map(|key| {
        user[*key].as_str().filter(|id| !id.trim().is_empty())
    })
}

fn backfill_user_id(client: &Client, server: &Url, token: &str) -> Result<(), &'static str> {
    let current = |stored: &str| serde_json::from_str::<Value>(stored).ok().filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    if account_user_id(&current(&LocalConfig::get_option(USER_INFO))).is_some() {
        return Ok(());
    }
    let user = json_response(client.get(endpoint(server, "/api/v1/auth/me")).bearer_auth(token), &[token])
        .map_err(|_| "auth_me_failed")?;
    let id = account_user_id(&user).ok_or("user_id_missing")?;
    if !signed_in_server().is_some_and(|(current, active)| current == *server && active == token) {
        return Ok(());
    }
    let id_server = ServerConfig::get().id_server;
    let mut updated = false;
    LocalConfig::update_options(|options, _| {
        if options.get(TOKEN).is_some_and(|value| value == token)
            && options.get(ACCOUNT_SERVER).is_some_and(|value| value == server.as_str())
            && options.get(ACCOUNT_ID_SERVER).is_some_and(|value| value == &id_server)
        {
            let mut info = options.get(USER_INFO).map_or_else(|| json!({}), |value| current(value));
            if account_user_id(&info).is_none() {
                info["id"] = json!(id);
                options.insert(USER_INFO.to_owned(), info.to_string());
                updated = true;
            }
        }
    }).map_err(|_| "user_info_write_failed")?;
    if updated {
        sync_same_account_secret()?;
        crate::service::notify_reload().map_err(|_| "host_reload_failed")?;
    }
    Ok(())
}

fn register_self_device(client: &Client, server: &Url, token: &str) {
    let id = Config::get_id();
    if id.is_empty() || id == "0" {
        return;
    }
    let uuid = librustdesk::common::encode64(hbb_common::get_uuid());
    let device_info = serde_json::from_str::<Value>(&librustdesk::get_login_device_info_json())
        .unwrap_or_default();
    let hostname = friendly_device_name(device_info["name"].as_str());
    let os = device_info["os"]
        .as_str()
        .filter(|value| !value.is_empty())
        .unwrap_or(std::env::consts::OS)
        .to_owned();
    let platform = if cfg!(target_os = "macos") {
        "Mac OS"
    } else if cfg!(target_os = "windows") {
        "Windows"
    } else {
        "Linux"
    };
    let username = std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_default();
    let sysinfo = json!({
        "id": id,
        "uuid": uuid,
        "hostname": hostname,
        "os": os,
        "username": username,
        "version": env!("CARGO_PKG_VERSION"),
    });
    match client
        .post(endpoint(server, "/api/sysinfo"))
        .bearer_auth(token)
        .json(&sysinfo)
        .send()
    {
        Ok(response) if response.status().is_success() => {}
        Ok(response) => hbb_common::log::warn!("Could not link the local device: sysinfo HTTP {}", response.status().as_u16()),
        Err(_) => hbb_common::log::warn!("Could not link the local device: sysinfo transport_error"),
    }
    let Ok(profile_resp) = client
        .post(endpoint(server, "/api/ab/personal"))
        .bearer_auth(token)
        .json(&json!({}))
        .send()
    else {
        return;
    };
    let Ok(profile) = decode(profile_resp, &[token]) else {
        return;
    };
    if let Some(guid) = profile["guid"].as_str().filter(|value| !value.is_empty()) {
        if let Err(error) = LocalConfig::update_options(|options, _| {
            if options.get(TOKEN).is_some_and(|current| current == token) {
                options.insert(ACCOUNT_AB_GUID.to_owned(), guid.to_owned());
            }
        }) {
            hbb_common::log::warn!("Could not save same-account settings: {error}");
            return;
        }
        if let Err(error) = sync_same_account_secret() {
            hbb_common::log::warn!("{error}");
            return;
        }
        if let Err(error) = crate::service::notify_reload() {
            hbb_common::log::warn!("{error}");
            return;
        }
        let peer_payload = json!({
            "id": id,
            "hostname": hostname,
            "username": username,
            "platform": platform,
            "alias": hostname,
        });
        let add_path = format!("/api/ab/peer/add/{guid}");
        if let Err(err) = client
            .post(endpoint(server, &add_path))
            .bearer_auth(token)
            .json(&peer_payload)
            .send()
        {
            hbb_common::log::debug!("RustDesk API {add_path} failed: {err}");
        }
    }
}

pub(crate) fn allow_same_account() -> bool {
    Config::get_option(ALLOW_SAME_ACCOUNT_OPTION) != "N"
}

pub(crate) fn set_allow_same_account(enabled: bool) -> Result<bool, &'static str> {
    let value = if enabled { "Y" } else { "N" };
    Config::update_options(&[(ALLOW_SAME_ACCOUNT_OPTION, value)])
        .map_err(|_| "Could not save same-account setting")?;
    sync_same_account_secret()?;
    Ok(allow_same_account())
}

pub(crate) fn same_account_secret() -> Option<String> {
    let (server, _) = signed_in_server()?;
    let username = current_account()?;
    let guid = LocalConfig::get_option(ACCOUNT_AB_GUID);
    if guid.is_empty() {
        return None;
    }
    use hbb_common::sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(b"kfr-same-account-v1|");
    hasher.update(server.as_str().as_bytes());
    hasher.update(b"|");
    hasher.update(username.as_bytes());
    hasher.update(b"|");
    hasher.update(guid.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Some(format!("kfr-sa:{hex}"))
}

pub(crate) fn sync_same_account_secret() -> Result<(), &'static str> {
    if !allow_same_account() {
        return embedded_cm::set_same_account(None, None);
    }
    let Some((server, _)) = signed_in_server() else {
        return embedded_cm::set_same_account(None, None);
    };
    let user_id = if allows_trust_ticket_api(&server) {
        let user_info = serde_json::from_str::<Value>(&LocalConfig::get_option(USER_INFO)).ok();
        user_info
            .as_ref()
            .and_then(account_user_id)
            .map(str::to_owned)
    } else {
        None
    };
    embedded_cm::set_same_account(same_account_secret(), user_id)
}

pub(crate) enum SessionCredentialError {
    Transient(String),
    Fatal(String),
}

impl From<String> for SessionCredentialError {
    fn from(error: String) -> Self {
        Self::Fatal(error)
    }
}

pub(crate) async fn session_credential(
    peer_id: &str,
    password: String,
) -> Result<SessionCredential, SessionCredentialError> {
    if !password.is_empty() {
        return Ok(SessionCredential::Password(password));
    }
    let Some((server, token)) = signed_in_server() else {
        hbb_common::log::info!("trust-ticket fallback: not_signed_in");
        return Ok(SessionCredential::Password(password));
    };
    let legacy = || SessionCredential::Password(same_account_secret().unwrap_or_default());
    if librustdesk::common::is_direct_ip_access(peer_id) || !allows_trust_ticket_api(&server) {
        hbb_common::log::info!("trust-ticket fallback: direct_address_or_unsupported_api");
        return Ok(legacy());
    }
    let client = async_http_client_for(&server)?;
    let response = client
        .post(endpoint(&server, "/api/v1/sessions/trust-ticket"))
        .bearer_auth(&token)
        .json(&json!({"target_peer_id": peer_id, "bind_target_key": true}))
        .send()
        .await;
    if !signed_in_server().is_some_and(|(current_server, current_token)| {
        current_server == server && current_token == token
    }) {
        hbb_common::log::info!("trust-ticket fallback: account_changed");
        return Ok(SessionCredential::Password(password));
    }
    let response = response.map_err(|error| {
        hbb_common::log::warn!("trust-ticket request failed: transport_error");
        let transient = error.is_timeout() || error.is_connect();
        let message = transport_error(error);
        if transient {
            SessionCredentialError::Transient(message)
        } else {
            SessionCredentialError::Fatal(message)
        }
    })?;
    match response.status() {
        StatusCode::NOT_FOUND => {
            let reason = if response.json::<Value>().await.is_ok_and(|body| body["error"] == "Device not found") {
                "device_not_found"
            } else {
                "unsupported_api"
            };
            hbb_common::log::info!("trust-ticket fallback: {reason}");
            Ok(legacy())
        }
        StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED => {
            hbb_common::log::info!("trust-ticket fallback: unsupported_api");
            Ok(legacy())
        }
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            hbb_common::log::warn!("trust-ticket rejected: account_unauthorized");
            Ok(SessionCredential::Password(password))
        }
        StatusCode::CONFLICT => {
            hbb_common::log::warn!("trust-ticket rejected: device_uuid_mismatch");
            Err("The target device conflicts with its rendezvous registration".to_owned().into())
        }
        status if status.is_success() => {
            let ticket: TrustTicket = response.json().await.map_err(transport_error)?;
            if !signed_in_server().is_some_and(|(current, active)| current == server && active == token) {
                hbb_common::log::info!("trust-ticket fallback: account_changed");
                return Ok(SessionCredential::Password(password));
            }
            if ticket.payload.target_peer_id != peer_id {
                hbb_common::log::warn!("trust-ticket rejected: peer_id_mismatch");
                return Err(RESPONSE_ERROR.to_owned().into());
            }
            if !ticket.matches_server_key(&ServerConfig::get().key) {
                hbb_common::log::warn!("trust-ticket rejected: key_mismatch");
                return Err(RESPONSE_ERROR.to_owned().into());
            }
            hbb_common::log::info!("trust-ticket issued");
            Ok(SessionCredential::TrustTicket {
                ticket: ticket.encode().map_err(str::to_owned)?,
                legacy_password: same_account_secret().unwrap_or_default(),
            })
        }
        status => {
            hbb_common::log::warn!("trust-ticket request failed: HTTP {}", status.as_u16());
            let bytes = response.bytes().await.map_err(transport_error)?;
            let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            let error = response_error(status, &body, &[&token]);
            if matches!(
                status,
                StatusCode::BAD_GATEWAY
                    | StatusCode::SERVICE_UNAVAILABLE
                    | StatusCode::GATEWAY_TIMEOUT
            ) {
                Err(SessionCredentialError::Transient(error))
            } else {
                Err(error.into())
            }
        }
    }
}

pub(crate) fn signed_in_server() -> Option<(Url, String)> {
    let [token, account_server, account_id_server] =
        LocalConfig::get_options([TOKEN, ACCOUNT_SERVER, ACCOUNT_ID_SERVER]).ok()?;
    if token.is_empty() {
        return None;
    }
    let config = ServerConfig::get();
    let server = parse_server(&config.api_server).ok()?;
    if account_server != server.as_str() || account_id_server != config.id_server {
        return None;
    }
    Some((server, token))
}

pub(crate) fn logout() -> Result<Value, String> {
    let token = LocalConfig::get_option(TOKEN);
    if token.is_empty() {
        crate::multiproto::ws_signal_client::refresh();
        sync_same_account_secret()?;
        crate::service::notify_reload()?;
        return Ok(json!({"ok": true}));
    }
    let server = LocalConfig::get_option(ACCOUNT_SERVER);
    LocalConfig::update_options(|options, _| {
        for key in [
            TOKEN,
            ACCOUNT_SERVER,
            ACCOUNT_ID_SERVER,
            ACCOUNT_USERNAME,
            ACCOUNT_AB_GUID,
            USER_INFO,
        ] {
            options.remove(key);
        }
    })
    .map_err(|_| "Could not clear RustDesk account")?;
    Ab::remove();
    crate::multiproto::ws_signal_client::refresh();
    sync_same_account_secret()?;
    // 先撤销本地凭据与同账号免密授权，再通知远端注销，避免网络等待期间继续放行入站连接。
    crate::service::notify_reload()?;
    let server = parse_server(&server)?;
    let response = http_client_for(&server)?
        .post(endpoint(&server, "/api/logout"))
        .bearer_auth(&token)
        .json(&identity())
        .send()
        .map_err(transport_error)?;
    if !response.status().is_success() {
        decode(response, &[&token])?;
    }
    Ok(json!({"ok": true}))
}

pub(crate) fn address_book() -> Result<Vec<AbPeer>, String> {
    let token = LocalConfig::get_option(TOKEN);
    if token.is_empty() {
        return Ok(Vec::new());
    }
    let server = server_url()?;
    if LocalConfig::get_option(ACCOUNT_SERVER) != server.as_str() {
        return Ok(Vec::new());
    }
    let client = http_client_for(&server)?;
    let fetched = fetch_address_book(&client, &server, &token);
    let _rpc = crate::config::RPC.lock().unwrap();
    if LocalConfig::get_option(TOKEN) != token
        || LocalConfig::get_option(ACCOUNT_SERVER) != server.as_str()
        || server_url()? != server
    {
        return Ok(Vec::new());
    }
    match fetched {
        Ok(entries) => {
            let peers = entries
                .iter()
                .flat_map(|entry| entry.peers.iter().cloned())
                .collect();
            let cache = Ab {
                access_token: token,
                ab_entries: entries,
            };
            Ab::store(serde_json::to_string(&cache).map_err(|_| RESPONSE_ERROR)?);
            Ok(peers)
        }
        Err(error) => {
            let cache = Ab::load();
            if cache.access_token == token {
                Ok(cache
                    .ab_entries
                    .into_iter()
                    .flat_map(|entry| entry.peers)
                    .collect())
            } else {
                Err(error)
            }
        }
    }
}

fn fetch_address_book(client: &Client, server: &Url, token: &str) -> Result<Vec<AbEntry>, String> {
    let profile = client
        .post(endpoint(server, "/api/ab/personal"))
        .bearer_auth(token)
        .json(&json!({}))
        .send()
        .map_err(transport_error)?;
    if profile.status() == StatusCode::NOT_FOUND {
        let legacy = json_response(
            client.get(endpoint(server, "/api/ab")).bearer_auth(token),
            &[token],
        )?;
        if legacy.is_null() {
            return Ok(Vec::new());
        }
        let data = legacy["data"].as_str().ok_or(RESPONSE_ERROR)?;
        let mut entry: AbEntry = serde_json::from_str(data).map_err(|_| RESPONSE_ERROR)?;
        entry.name = "Legacy address book".to_owned();
        return Ok(vec![entry]);
    }
    let profile = decode(profile, &[token])?;
    let guid = profile["guid"]
        .as_str()
        .filter(|guid| !guid.is_empty())
        .ok_or(RESPONSE_ERROR)?;
    let mut entry = AbEntry {
        guid: guid.to_owned(),
        name: "My address book".to_owned(),
        ..Default::default()
    };
    const PAGE_SIZE: usize = 100;
    for page in 1..=100 {
        let result = json_response(
            client
                .post(endpoint(server, "/api/ab/peers"))
                .bearer_auth(token)
                .query(&[
                    ("current", page.to_string()),
                    ("pageSize", PAGE_SIZE.to_string()),
                    ("ab", guid.to_owned()),
                ])
                .json(&json!({})),
            &[token],
        )?;
        let total = result["total"].as_u64().ok_or(RESPONSE_ERROR)?;
        let peers = serde_json::from_value::<Vec<AbPeer>>(result["data"].clone())
            .map_err(|_| RESPONSE_ERROR)?;
        entry.peers.extend(peers);
        if (page * PAGE_SIZE) as u64 >= total {
            let mut result_entries = vec![entry];
            if let Ok(group_peers) = fetch_accessible_device_groups(client, server, token) {
                if !group_peers.is_empty() {
                    result_entries.push(AbEntry {
                        guid: "device-group".to_owned(),
                        name: "Accessible devices".to_owned(),
                        peers: group_peers,
                        ..Default::default()
                    });
                }
            }
            return Ok(result_entries);
        }
    }
    Err("RustDesk address book exceeds the page limit".into())
}

fn fetch_accessible_device_groups(
    client: &Client,
    server: &Url,
    token: &str,
) -> Result<Vec<AbPeer>, String> {
    let response = client
        .post(endpoint(server, "/api/device-group/accessible"))
        .bearer_auth(token)
        .query(&[("current", "1"), ("pageSize", "100")])
        .json(&json!({}))
        .send()
        .map_err(transport_error)?;
    if !response.status().is_success() {
        return Ok(Vec::new());
    }
    let body = decode(response, &[token])?;
    let Some(items) = body["data"].as_array() else {
        return Ok(Vec::new());
    };
    let mut peers = Vec::new();
    for item in items {
        let Some(id) = item["id"].as_str().filter(|value| !value.is_empty()) else {
            continue;
        };
        let info = &item["info"];
        let hostname = info["device_name"]
            .as_str()
            .or_else(|| item["hostname"].as_str())
            .unwrap_or_default()
            .to_owned();
        let platform = info["os"]
            .as_str()
            .or_else(|| item["platform"].as_str())
            .unwrap_or_default()
            .to_owned();
        let username = info["username"]
            .as_str()
            .or_else(|| item["username"].as_str())
            .unwrap_or_default()
            .to_owned();
        let alias = item["alias"]
            .as_str()
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| hostname.clone());
        peers.push(AbPeer {
            id: id.to_owned(),
            hostname,
            platform,
            username,
            alias,
            ..Default::default()
        });
    }
    Ok(peers)
}

fn is_ip_https_server(server: &Url) -> bool {
    server.scheme() == "https"
        && server
            .host_str()
            .is_some_and(|host| host.trim_matches(['[', ']']).parse::<IpAddr>().is_ok())
}

fn http_client_for(server: &Url) -> Result<Client, String> {
    let mut builder = Client::builder()
        .use_rustls_tls()
        .redirect(Policy::none())
        .timeout(TIMEOUT);
    if is_ip_https_server(server) {
        // 纯 IP 自建服务器使用 kfrs --tls-auto 自签证书，域名仍严格校验系统信任链。
        builder = builder.danger_accept_invalid_certs(true);
    }
    builder.build().map_err(transport_error)
}

fn async_http_client_for(server: &Url) -> Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder()
        .use_rustls_tls()
        .redirect(Policy::none())
        .timeout(TIMEOUT);
    if is_ip_https_server(server) {
        builder = builder.danger_accept_invalid_certs(true);
    }
    builder.build().map_err(transport_error)
}

fn is_generic_hostname(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower.is_empty()
        || lower == "bogon"
        || lower == "localhost"
        || lower == "localhost.localdomain"
        || lower == "unknown"
}

fn friendly_device_name(fallback: Option<&str>) -> String {
    #[cfg(target_os = "macos")]
    {
        static COMPUTER_NAME: OnceLock<Option<String>> = OnceLock::new();
        let name = COMPUTER_NAME.get_or_init(|| {
            std::process::Command::new("/usr/sbin/scutil")
                .args(["--get", "ComputerName"])
                .output()
                .ok()
                .filter(|out| out.status.success())
                .and_then(|out| String::from_utf8(out.stdout).ok())
                .map(|value| value.trim().to_owned())
                .filter(|value| !is_generic_hostname(value))
        });
        if let Some(name) = name {
            return name.clone();
        }
    }
    fallback
        .map(str::trim)
        .filter(|value| !is_generic_hostname(value))
        .unwrap_or("KenFutRemote")
        .to_owned()
}

fn server_url() -> Result<Url, &'static str> {
    parse_server(&ServerConfig::get().api_server)
}

fn parse_server(server: &str) -> Result<Url, &'static str> {
    let server = Url::parse(server).map_err(|_| "Configure a RustDesk API server")?;
    if !matches!(server.scheme(), "http" | "https")
        || !server.has_host()
        || !server.username().is_empty()
        || server.password().is_some()
        || server.query().is_some()
        || server.fragment().is_some()
    {
        return Err("Invalid RustDesk API server URL");
    }
    Ok(server)
}

fn endpoint(server: &Url, path: &str) -> Url {
    let mut url = server.clone();
    url.set_path(&format!("{}{path}", server.path().trim_end_matches('/')));
    url
}

fn identity() -> Value {
    json!({
        "id": Config::get_id(),
        "uuid": librustdesk::common::encode64(hbb_common::get_uuid()),
    })
}

fn requires_totp(body: &Value) -> bool {
    body["type"] == "tfa_check" || body["totp_required"] == true || body["requires_totp"] == true
}

fn json_response(request: RequestBuilder, secrets: &[&str]) -> Result<Value, String> {
    json_response_with_status(request, secrets).map(|(_, body)| body)
}

fn json_response_with_status(
    request: RequestBuilder,
    secrets: &[&str],
) -> Result<(StatusCode, Value), String> {
    let response = request.send().map_err(transport_error)?;
    Ok((response.status(), decode(response, secrets)?))
}

fn decode(response: Response, secrets: &[&str]) -> Result<Value, String> {
    let status = response.status();
    let bytes = response.bytes().map_err(transport_error)?;
    let body = match serde_json::from_slice::<Value>(&bytes) {
        Ok(body) => body,
        Err(_) => return Err(format!("RustDesk API HTTP {status}: {RESPONSE_ERROR}")),
    };
    if status.is_success() && body["error"].is_null() && body["ok"] != false {
        Ok(body)
    } else {
        Err(response_error(status, &body, secrets))
    }
}

fn response_error(status: StatusCode, body: &Value, secrets: &[&str]) -> String {
    let mut error = format!("RustDesk API HTTP {status}");
    let detail = [
        &body["message"],
        &body["msg"],
        &body["error"]["message"],
        &body["error"],
    ]
    .into_iter()
    .find_map(|field| {
        field
            .as_str()
            .map(str::trim)
            .filter(|text| !text.is_empty())
    });
    if let Some(detail) = detail {
        let mut detail = detail.to_owned();
        for secret in secrets
            .iter()
            .copied()
            .chain(
                [
                    "password",
                    "access_token",
                    "token",
                    "secret",
                    "refresh_token",
                ]
                .into_iter()
                .filter_map(|key| body[key].as_str()),
            )
            .filter(|secret| !secret.is_empty())
        {
            detail = detail.replace(secret, "[redacted]");
        }
        let detail: String = detail
            .chars()
            .filter(|ch| !ch.is_control())
            .take(512)
            .collect();
        error.push_str(": ");
        error.push_str(&detail);
    } else if requires_totp(body) {
        error.push_str(": Two-factor authentication (TOTP) required");
    } else if status.is_success() {
        error.push_str(": The server response did not contain a successful result");
    }
    error
}

fn transport_error(error: reqwest::Error) -> String {
    let error = error.without_url();
    let mut message = if error.is_timeout() {
        "RustDesk API request timed out".to_owned()
    } else {
        format!("RustDesk API: {error}")
    };
    let mut cause = error.source();
    while let Some(error) = cause {
        let detail = error.to_string();
        if !message.ends_with(&detail) {
            message.push_str(": ");
            message.push_str(&detail);
        }
        cause = error.source();
    }
    message
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        thread,
    };

    #[test]
    fn api_preserves_http_status_and_messages_without_credentials() {
        for field in ["error", "message", "msg"] {
            let body = json!({(field): "Wrong password TEST_PASSWORD; token TEST_TOKEN", "token": "TEST_TOKEN"});
            let error = response_error(StatusCode::UNAUTHORIZED, &body, &["TEST_PASSWORD"]);
            assert!(error.contains("401"));
            assert!(error.contains("Wrong password"));
            assert!(!error.contains("TEST_PASSWORD") && !error.contains("TEST_TOKEN"));
        }
        assert!(
            response_error(StatusCode::FORBIDDEN, &json!({"totp_required": true}), &[])
                .contains("TOTP")
        );
    }

    #[test]
    fn non_json_http_error_keeps_the_status() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut client, _) = listener.accept().unwrap();
            let mut request = [0; 1024];
            assert!(client.read(&mut request).unwrap() > 0);
            client.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 4\r\nConnection: close\r\n\r\noops").unwrap();
        });
        let client = Client::builder()
            .no_proxy()
            .timeout(TIMEOUT)
            .build()
            .unwrap();
        let response = json_response(client.get(format!("http://{address}/")), &[]);
        server.join().unwrap();
        assert!(response.unwrap_err().contains("503 Service Unavailable"));
    }

    #[test]
    fn transport_causes_are_reported_without_request_urls() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let client = Client::builder()
            .no_proxy()
            .timeout(TIMEOUT)
            .build()
            .unwrap();
        let error = json_response(
            client.get(format!("http://{address}/?token=TEST_TOKEN")),
            &[],
        )
        .unwrap_err();
        assert!(error.to_ascii_lowercase().contains("refused"), "{error}");
        assert!(!error.contains("TEST_TOKEN"));
    }

    #[test]
    fn request_timeout_has_an_actionable_error() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (finished, done) = std::sync::mpsc::channel();
        let server = thread::spawn(move || {
            let (_connection, _) = listener.accept().unwrap();
            done.recv_timeout(TIMEOUT).unwrap();
        });
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(200))
            .build()
            .unwrap();
        let error = json_response(client.get(format!("http://{address}/")), &[]).unwrap_err();
        finished.send(()).unwrap();
        server.join().unwrap();
        assert!(error.contains("timed out"), "{error}");
    }
}
