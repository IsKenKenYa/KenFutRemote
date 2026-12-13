use hbb_common::config::{Ab, AbEntry, AbPeer, LocalConfig};
use reqwest::{StatusCode, Url, blocking::Client};
use serde_json::json;

use super::{
    ACCOUNT_SERVER, RESPONSE_ERROR, TOKEN,
    http::{decode, endpoint, http_client_for, json_response, server_url, transport_error},
};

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
