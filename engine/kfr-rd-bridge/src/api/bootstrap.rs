use hbb_common::{
    base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD},
    sha2::{Digest, Sha256},
};
use reqwest::Url;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    RESPONSE_ERROR,
    http::{endpoint, http_client_for, json_response, parse_server},
};
use crate::config::ServerConfig;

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
    let body = json_response(http_client_for(&server)?.get(server), &[])?;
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
        derp_ws_url: response.derp_ws_url.unwrap_or_default(),
        access_code: response.access_code.unwrap_or_else(|| {
            if server_url.trim_start().starts_with("kfr://") {
                server_url.trim().into()
            } else {
                String::new()
            }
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
        let payload = URL_SAFE_NO_PAD
            .decode(encoded)
            .map_err(|_| "Invalid server access code")?;
        let code: AccessCode =
            serde_json::from_slice(&payload).map_err(|_| "Invalid server access code")?;
        let url = bootstrap_url(&code.u)?;
        if code.fp.len() != 64
            || !code.fp.bytes().all(|byte| byte.is_ascii_hexdigit())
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
