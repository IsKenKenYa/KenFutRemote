#[cfg(target_os = "macos")]
use std::sync::OnceLock;

use hbb_common::config::{Ab, Config, LocalConfig};
use librustdesk::embedded_cm::{self, ALLOW_SAME_ACCOUNT_OPTION};
use reqwest::{Url, blocking::Client};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{assembly::easytier::MeshConfig, config::ServerConfig};

mod address_book;
mod bootstrap;
pub(crate) mod http;
mod trust_ticket;

pub(crate) use address_book::address_book;
pub(crate) use bootstrap::bootstrap_server;
#[cfg(test)]
pub(crate) use bootstrap::parse_bootstrap_response;
pub(crate) use trust_ticket::{SessionCredentialError, session_credential};
use http::{
    async_http_client_for, decode, endpoint, http_client_for, json_response,
    json_response_with_status, parse_server, response_error, server_url, transport_error,
};
use trust_ticket::allows_trust_ticket_api;

const TOKEN: &str = "access_token";
const ACCOUNT_SERVER: &str = "kfr-account-server";
const ACCOUNT_ID_SERVER: &str = "kfr-account-id-server";
const ACCOUNT_USERNAME: &str = "kfr-account-username";
const ACCOUNT_AB_GUID: &str = "kfr-account-ab-guid";
const USER_INFO: &str = "user_info";
const RESPONSE_ERROR: &str = "Invalid RustDesk API response";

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

pub(crate) async fn fetch_mesh_config(peer_id: &str, server: &Url, token: &str) -> Result<MeshConfig, String> {
    async_http_client_for(server)?
        .get(endpoint(server, "/api/v1/mesh/config"))
        .query(&[("peer_id", peer_id)])
        .bearer_auth(token)
        .send()
        .await
        .map_err(transport_error)?
        .error_for_status()
        .map_err(transport_error)?
        .json()
        .await
        .map_err(transport_error)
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

fn identity() -> Value {
    json!({
        "id": Config::get_id(),
        "uuid": librustdesk::common::encode64(hbb_common::get_uuid()),
    })
}

fn requires_totp(body: &Value) -> bool {
    body["type"] == "tfa_check" || body["totp_required"] == true || body["requires_totp"] == true
}
