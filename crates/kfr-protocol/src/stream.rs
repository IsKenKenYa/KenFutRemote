//! Streaming handshake (`ConnectOptions`) and runtime-mutable `CaptureSettingRequest`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::auth::DevicePlatform;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VideoCodec {
    H264,
    Hevc,
    Av1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChromaFormat {
    Yuv420,
    Yuv444,
}

/// Inclusive capability version range (`min..=max`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeatureRange {
    pub min: u16,
    pub max: u16,
}

impl FeatureRange {
    pub const fn new(min: u16, max: u16) -> Self {
        Self { min, max }
    }

    pub fn negotiate(self, peer: Self) -> Option<u16> {
        let lower = self.min.max(peer.min);
        let upper = self.max.min(peer.max);
        (lower <= upper).then_some(upper)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeatureManifest {
    pub features: BTreeMap<String, FeatureRange>,
}

impl FeatureManifest {
    pub fn insert(&mut self, name: impl Into<String>, range: FeatureRange) {
        self.features.insert(name.into(), range);
    }

    pub fn intersect(&self, peer: &Self) -> BTreeMap<String, u16> {
        let mut agreed = BTreeMap::new();
        for (name, local_range) in &self.features {
            if let Some(peer_range) = peer.features.get(name)
                && let Some(ver) = local_range.negotiate(*peer_range)
            {
                agreed.insert(name.clone(), ver);
            }
        }
        agreed
    }
}

/// One-time connection handshake options fixed when opening a streaming session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectOptions {
    pub protocol_version: u16,
    pub session_id: String,
    pub client_user_id: String,
    pub client_device_id: String,
    pub client_platform: DevicePlatform,
    pub supported_codecs: Vec<VideoCodec>,
    pub feature_manifest: FeatureManifest,
}

/// Runtime-mutable video capture settings applied during an active session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureSettingRequest {
    pub codec: VideoCodec,
    pub width: u32,
    pub height: u32,
    pub fps: u16,
    pub bitrate_kbps: u32,
    pub chroma: ChromaFormat,
    pub hdr10: bool,
}

impl CaptureSettingRequest {
    pub fn lan_default() -> Self {
        Self {
            codec: VideoCodec::Hevc,
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 20_000,
            chroma: ChromaFormat::Yuv420,
            hdr10: false,
        }
    }

    pub fn relay_default() -> Self {
        Self {
            codec: VideoCodec::Hevc,
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 6_000,
            chroma: ChromaFormat::Yuv420,
            hdr10: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feature_manifest_intersects_ranges() {
        let mut a = FeatureManifest::default();
        a.insert("quic_relay", FeatureRange::new(1, 2));
        let mut b = FeatureManifest::default();
        b.insert("quic_relay", FeatureRange::new(2, 3));
        assert_eq!(a.intersect(&b).get("quic_relay"), Some(&2));
    }
}
