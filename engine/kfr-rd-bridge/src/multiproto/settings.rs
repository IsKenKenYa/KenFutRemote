use base::{
    config::keys::{
        OPTION_KFR_CHROMA_444, OPTION_KFR_STREAM_BITRATE_MBPS, OPTION_KFR_TRANSPORT_MODE,
    },
    message_proto::KfrStreamBitrate,
};
use hbb_common::config::Config;
use librustdesk::StreamBitrate;

use super::{TransportMode, TransportTier};

#[derive(Clone, Copy, Default)]
pub(crate) struct StreamSettings {
    pub mode: TransportMode,
    pub bitrate: StreamBitrate,
}

impl StreamSettings {
    pub fn read(peer_option: impl Fn(&str) -> String) -> Result<Self, &'static str> {
        let option = |key| {
            let peer = peer_option(key);
            if peer.is_empty() {
                Config::get_option(key)
            } else {
                peer
            }
        };
        let mode = TransportMode::from_option(&option(OPTION_KFR_TRANSPORT_MODE))?;
        let bitrate = parse_bitrate(
            &option(OPTION_KFR_STREAM_BITRATE_MBPS),
            &option(OPTION_KFR_CHROMA_444),
        )?;
        Ok(Self { mode, bitrate })
    }

    pub fn profile(self, tier: TransportTier) -> KfrStreamBitrate {
        KfrStreamBitrate {
            bitrate_mbps: self.bitrate.bitrate_mbps,
            chroma_444: self.bitrate.chroma_444,
            lan_direct: tier == TransportTier::LanDirect,
            usb_wired: tier.bypass_abr(),
            effective_ceiling_mbps: tier.bitrate_ceiling_mbps(),
            ceiling_reason: tier.ceiling_reason().into(),
            ..Default::default()
        }
    }
}

pub(crate) fn parse_bitrate(bitrate: &str, chroma: &str) -> Result<StreamBitrate, &'static str> {
    const INVALID_BITRATE: &str = "bitrate_mbps must be 0 (Auto) or an integer from 5 through 500";
    let bitrate = if bitrate.is_empty() {
        0
    } else {
        bitrate.parse().map_err(|_| INVALID_BITRATE)?
    };
    let chroma = match chroma {
        "" | "N" => false,
        "Y" => true,
        _ => return Err("Invalid chroma_444 setting"),
    };
    StreamBitrate::new(bitrate, chroma).ok_or(INVALID_BITRATE)
}
