//! Placeholder (M2+): Declarative hardware capability & GPU fallback policy schema
//! backed by `config/kfr-policy.default.json`.

use serde::{Deserialize, Serialize};

use crate::auth::DevicePlatform;
use crate::stream::VideoCodec;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwarePolicyRuleStub {
    pub id: String,
    pub platform: DevicePlatform,
    pub gpu_regex: String,
    pub disable_codecs: Vec<VideoCodec>,
}
