use std::time::Duration;

use hbb_common::config::{Ab, AbEntry, AbPeer, Config, LocalConfig};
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
const ALLOW_SAME_ACCOUNT: &str = "kfr-allow-same-account";
const USER_INFO: &str = "user_info";
const REQUEST_ERROR: &str = "RustDesk API request failed";
const RESPONSE_ERROR: &str = "Invalid RustDesk API response";

#[derive(Deserialize)]
pub(crate) struct Credentials {
    username: String,
    password: String,
    totp_code: Option<String>,
}

pub(crate) fn login(credentials: Credentials) -> Result<Value, &'static str> {
    if credentials.username.trim().is_empty() || credentials.password.is_empty() {
        return Err("Username and password are required");
    }
    let server = server_url()?;
    let client = http_client()?;
    let identity = identity();
    let mut request = json!({
        "username": credentials.username,
        "password": credentials.password,
        "id": identity["id"],
        "uuid": identity["uuid"],
        "type": "account",
        "autoLogin": true,
        "deviceInfo": serde_json::from_str::<Value>(&librustdesk::get_login_device_info_json())
            .map_err(|_| RESPONSE_ERROR)?,
    });
    let mut response = json_response(client.post(endpoint(&server, "/api/login")).json(&request))?;
    if let Some(code) = credentials.totp_code.filter(|code| !code.is_empty()) {
        if response["type"] == "tfa_check" {
            request["type"] = json!("tfa_code");
            request["tfaCode"] = json!(code);
            if let Some(secret) = response.get("secret") {
                request["secret"] = secret.clone();
            }
            response = json_response(client.post(endpoint(&server, "/api/login")).json(&request))?;
        }
    }
    let token = response["access_token"]
        .as_str()
        .filter(|token| !token.is_empty())
        .ok_or("RustDesk login requires valid credentials and verification")?;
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
    })
    .map_err(|_| "Could not save RustDesk account")?;
    register_self_device(&client, &server, token);
    Ok(json!({"access_token": token}))
}

pub(crate) fn current_account() -> Option<String> {
    if LocalConfig::get_option(TOKEN).is_empty() {
        return None;
    }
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
    let token = LocalConfig::get_option(TOKEN);
    if token.is_empty() {
        return;
    }
    let Ok(server) = server_url() else {
        return;
    };
    if LocalConfig::get_option(ACCOUNT_SERVER) != server.as_str() {
        return;
    }
    if let Ok(client) = http_client() {
        register_self_device(&client, &server, &token);
    }
}

fn register_self_device(client: &Client, server: &Url, token: &str) {
    let id = Config::get_id();
    if id.is_empty() {
        return;
    }
    let uuid = librustdesk::common::encode64(hbb_common::get_uuid());
    let device_info =
        serde_json::from_str::<Value>(&librustdesk::get_login_device_info_json()).unwrap_or_default();
    let hostname = device_info["name"]
        .as_str()
        .filter(|value| !value.is_empty())
        .unwrap_or("KenFutRemote")
        .to_owned();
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
    if let Err(err) = client
        .post(endpoint(server, "/api/sysinfo"))
        .bearer_auth(token)
        .json(&sysinfo)
        .send()
    {
        hbb_common::log::debug!("RustDesk API /api/sysinfo failed: {err}");
    }
    let Ok(profile_resp) = client
        .post(endpoint(server, "/api/ab/personal"))
        .bearer_auth(token)
        .json(&json!({}))
        .send()
    else {
        return;
    };
    let Ok(profile) = decode(profile_resp) else {
        return;
    };
    if let Some(guid) = profile["guid"].as_str().filter(|value| !value.is_empty()) {
        let _ = LocalConfig::update_options(|options, _| {
            options.insert(ACCOUNT_AB_GUID.to_owned(), guid.to_owned());
        });
        sync_same_account_secret();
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
    Config::get_option(ALLOW_SAME_ACCOUNT) != "N"
}

pub(crate) fn set_allow_same_account(enabled: bool) -> Result<bool, &'static str> {
    let value = if enabled { "Y" } else { "N" };
    Config::update_options(&[(ALLOW_SAME_ACCOUNT, value)])
        .map_err(|_| "Could not save same-account setting")?;
    sync_same_account_secret();
    Ok(allow_same_account())
}

pub(crate) fn same_account_secret() -> Option<String> {
    let token = LocalConfig::get_option(TOKEN);
    if token.is_empty() {
        return None;
    }
    let server = LocalConfig::get_option(ACCOUNT_SERVER);
    let username = current_account()?;
    let guid = LocalConfig::get_option(ACCOUNT_AB_GUID);
    if server.is_empty() || guid.is_empty() {
        return None;
    }
    use hbb_common::sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(b"kfr-same-account-v1|");
    hasher.update(server.as_bytes());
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

pub(crate) fn sync_same_account_secret() {
    let secret = if allow_same_account() {
        same_account_secret()
    } else {
        None
    };
    librustdesk::embedded_cm::set_same_account_secret(secret);
}

pub(crate) fn logout() -> Result<Value, &'static str> {
    let token = LocalConfig::get_option(TOKEN);
    if token.is_empty() {
        return Ok(json!({"ok": true}));
    }
    let server = LocalConfig::get_option(ACCOUNT_SERVER);
    let remote = parse_server(&server).and_then(|server| {
        http_client()?
            .post(endpoint(&server, "/api/logout"))
            .bearer_auth(token)
            .json(&identity())
            .send()
            .and_then(Response::error_for_status)
            .map_err(|_| REQUEST_ERROR)
    });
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
    sync_same_account_secret();
    // 本地退出无需等服务器恢复。远端退出请求失败时也要清除本地凭据。
    if remote.is_err() {
        hbb_common::log::warn!("RustDesk API logout request failed");
    }
    Ok(json!({"ok": true}))
}

pub(crate) fn session_token(id: &str) -> String {
    if hbb_common::is_ip_str(id) || hbb_common::is_domain_port_str(id) {
        return String::new();
    }
    let config = ServerConfig::get();
    if config.id_server == LocalConfig::get_option(ACCOUNT_ID_SERVER) {
        if let Ok(server) = parse_server(&config.api_server) {
            if server.as_str() == LocalConfig::get_option(ACCOUNT_SERVER) {
                return LocalConfig::get_option(TOKEN);
            }
        }
    }
    String::new()
}

pub(crate) fn address_book() -> Result<Vec<AbPeer>, &'static str> {
    let token = LocalConfig::get_option(TOKEN);
    if token.is_empty() {
        return Ok(Vec::new());
    }
    let server = server_url()?;
    if LocalConfig::get_option(ACCOUNT_SERVER) != server.as_str() {
        return Ok(Vec::new());
    }
    let client = http_client()?;
    match fetch_address_book(&client, &server, &token) {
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

fn fetch_address_book(
    client: &Client,
    server: &Url,
    token: &str,
) -> Result<Vec<AbEntry>, &'static str> {
    let profile = client
        .post(endpoint(server, "/api/ab/personal"))
        .bearer_auth(token)
        .json(&json!({}))
        .send()
        .map_err(|_| REQUEST_ERROR)?;
    if profile.status() == StatusCode::NOT_FOUND {
        let legacy = json_response(client.get(endpoint(server, "/api/ab")).bearer_auth(token))?;
        if legacy.is_null() {
            return Ok(Vec::new());
        }
        let data = legacy["data"].as_str().ok_or(RESPONSE_ERROR)?;
        let mut entry: AbEntry = serde_json::from_str(data).map_err(|_| RESPONSE_ERROR)?;
        entry.name = "Legacy address book".to_owned();
        return Ok(vec![entry]);
    }
    let profile = decode(profile)?;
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
    Err("RustDesk address book exceeds the page limit")
}

fn fetch_accessible_device_groups(
    client: &Client,
    server: &Url,
    token: &str,
) -> Result<Vec<AbPeer>, &'static str> {
    let response = client
        .post(endpoint(server, "/api/device-group/accessible"))
        .bearer_auth(token)
        .query(&[("current", "1"), ("pageSize", "100")])
        .json(&json!({}))
        .send()
        .map_err(|_| REQUEST_ERROR)?;
    if !response.status().is_success() {
        return Ok(Vec::new());
    }
    let body = decode(response)?;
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

fn http_client() -> Result<Client, &'static str> {
    Client::builder()
        .use_rustls_tls()
        .redirect(Policy::none())
        .timeout(TIMEOUT)
        .build()
        .map_err(|_| REQUEST_ERROR)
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

fn json_response(request: RequestBuilder) -> Result<Value, &'static str> {
    decode(request.send().map_err(|_| REQUEST_ERROR)?)
}

fn decode(response: Response) -> Result<Value, &'static str> {
    let status = response.status();
    let body: Value = response.json().map_err(|_| RESPONSE_ERROR)?;
    if status.is_success() && body["error"].is_null() {
        Ok(body)
    } else {
        Err(REQUEST_ERROR)
    }
}
