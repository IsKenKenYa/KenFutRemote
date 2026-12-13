use std::collections::{BTreeMap, HashSet};

use hbb_common::config::{Config, LanPeers, LocalConfig, PeerConfig};
use librustdesk::peer_online;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Response, parse};
use crate::{api, config::STATE};

#[derive(Deserialize)]
struct PeerId {
    id: String,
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

pub(super) fn list_peers() -> Response {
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

pub(super) fn set_alias(parameters: Value) -> Response {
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

pub(super) fn set_favorite(parameters: Value) -> Response {
    let PeerFavorite { id, favorite } = parse(parameters)?;
    validate_peer(&id)?;
    update_peers(|_, favorites| {
        favorites.retain(|peer| peer != &id);
        if favorite {
            favorites.push(id);
        }
    })
}

pub(super) fn remove(parameters: Value) -> Response {
    let PeerId { id } = parse(parameters)?;
    validate_peer(&id)?;
    PeerConfig::remove_checked(&id).map_err(|_| "Could not remove peer")?;
    update_peers(|options, favorites| {
        options.remove(&format!("kfr-peer-alias-{id}"));
        options.insert(format!("kfr-peer-hidden-{id}"), "Y".to_owned());
        favorites.retain(|peer| peer != &id);
    })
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
