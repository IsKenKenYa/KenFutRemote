use std::sync::Arc;

use base::config::{
    keys::{
        OPTION_CODEC_PREFERENCE, OPTION_CUSTOM_FPS, OPTION_KFR_CODEC_OVERRIDE,
        OPTION_KFR_STREAM_PRESET, OPTION_KFR_TRANSPORT_MODE,
    },
    stream_preset,
};
use hbb_common::config::{Config, PeerConfig};
use librustdesk::Data;

use super::{Connection, get};
use crate::{
    ffi::{INVALID, UNAVAILABLE},
    multiproto::settings::StreamSettings,
    rpc::validate_peer,
};

const STREAM_UNAVAILABLE: &str = "Video session is unavailable";

impl Connection {
    fn peer_id(&self) -> Result<String, &'static str> {
        let login = self.session.lc.read().map_err(|_| STREAM_UNAVAILABLE)?;
        Ok(login.get_id().to_owned())
    }
}

pub(crate) fn set_stream_preset(
    preset: &str,
    peer_id: Option<&str>,
    session_handle: Option<u64>,
) -> Result<i32, &'static str> {
    let (fps, quality) = stream_preset(preset).ok_or("Unknown stream preset")?;
    let session = video_session(peer_id, session_handle)?;
    let fps_option = fps.to_string();
    let options = [
        (OPTION_KFR_STREAM_PRESET, preset),
        (OPTION_CUSTOM_FPS, fps_option.as_str()),
    ];
    if let Some(peer_id) = peer_id {
        PeerConfig::update_stream_options(peer_id, &options, Some(quality))
            .map_err(|_| "Could not save peer stream preset")?;
    } else {
        Config::update_options(&options).map_err(|_| "Could not save stream preset")?;
    }
    if let Some(session) = session {
        session
            .command(|| {
                let mut login = session.session.lc.write().map_err(|_| UNAVAILABLE)?;
                let message = login
                    .set_embedded_stream_profile(fps, quality)
                    .ok_or(INVALID)?;
                session.send_command(Data::Message(message))
            })
            .map_err(|_| STREAM_UNAVAILABLE)?;
    }
    Ok(fps)
}

pub(crate) fn set_preferred_codec(
    codec: &str,
    peer_id: Option<&str>,
    session_handle: Option<u64>,
) -> Result<(), &'static str> {
    if !matches!(codec, "auto" | "h265" | "h264" | "av1") {
        return Err("Unknown preferred codec");
    }
    let session = video_session(peer_id, session_handle)?;
    let session_peer = session
        .as_ref()
        .map(|session| session.peer_id())
        .transpose()?;
    let options = [(OPTION_CODEC_PREFERENCE, codec)];
    if let Some(peer_id) = peer_id.or(session_peer.as_deref()) {
        let peer_options = [options[0], (OPTION_KFR_CODEC_OVERRIDE, "Y")];
        PeerConfig::update_stream_options(peer_id, &peer_options, None)
            .map_err(|_| "Could not save peer codec preference")?;
    }
    Config::update_options(&options).map_err(|_| "Could not save codec preference")?;
    if let Some(session) = session {
        session
            .command(|| {
                let message = session
                    .session
                    .lc
                    .read()
                    .map_err(|_| UNAVAILABLE)?
                    .update_supported_decodings();
                session.send_command(Data::Message(message))
            })
            .map_err(|_| STREAM_UNAVAILABLE)?;
    }
    Ok(())
}

pub(crate) fn update_stream_settings(
    peer_id: Option<&str>,
    session_handle: Option<u64>,
    options: &[(&str, &str)],
    apply: impl FnOnce(&mut StreamSettings),
) -> Result<(), &'static str> {
    let session = video_session(peer_id, session_handle)?;
    let session_peer = session
        .as_ref()
        .map(|session| session.peer_id())
        .transpose()?;
    if let Some(peer) = peer_id.or(session_peer.as_deref()) {
        PeerConfig::update_stream_options(peer, options, None)
            .map_err(|_| "Could not save peer stream settings")?;
    } else {
        let locked = hbb_common::config::OVERWRITE_SETTINGS.read().unwrap();
        if options
            .iter()
            .any(|(key, value)| locked.get(*key).is_some_and(|v| v != value))
        {
            return Err("Stream settings are locked");
        }
        drop(locked);
        Config::update_options(options).map_err(|_| "Could not save stream settings")?;
    }
    if let Some(session) = session {
        session
            .command(|| {
                let profile = session.session.ui_handler.configure_stream(apply);
                if options
                    .iter()
                    .any(|(key, _)| *key == OPTION_KFR_TRANSPORT_MODE)
                {
                    session.send_command(Data::KfrVideoModeChanged)
                } else {
                    let message = session
                        .session
                        .lc
                        .write()
                        .map_err(|_| UNAVAILABLE)?
                        .update_kfr_stream_bitrate(profile);
                    session.send_command(Data::Message(message))
                }
            })
            .map_err(|_| STREAM_UNAVAILABLE)?;
    }
    Ok(())
}

fn video_session(
    peer_id: Option<&str>,
    handle: Option<u64>,
) -> Result<Option<Arc<Connection>>, &'static str> {
    if let Some(peer_id) = peer_id {
        validate_peer(peer_id)?;
    }
    let Some(handle) = handle else {
        return Ok(None);
    };
    let session = get(handle).map_err(|_| STREAM_UNAVAILABLE)?;
    if !session.session.ui_handler.connected() {
        return Err(STREAM_UNAVAILABLE);
    }
    session
        .command(|| session.require_video())
        .map_err(|_| STREAM_UNAVAILABLE)?;
    if let Some(peer_id) = peer_id {
        if peer_id != session.peer_id()? {
            return Err("Video session belongs to a different peer");
        }
    }
    Ok(Some(session))
}
