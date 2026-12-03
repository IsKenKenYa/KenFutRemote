use std::{net::SocketAddr, sync::Arc};

use anyhow::Result;
use kfr_protocol::{auth::DevicePlatform, extensions::media::{HostMediaCapabilities, SessionPermissions}};

use crate::store::KfrStateStore;

use super::{KfrCoreHostHandle, KfrMediaHostSessionCb, KfrMediaInputCb, SendCtx};

impl KfrCoreHostHandle {
    /// 启动无采集器的宿主，仅提供认证和媒体 TLS，不宣称支持任何编码器或输入权限。
    /// 须在 Tokio 运行时之外调用，并通过 `stop` 关闭。
    pub fn start_without_capture(
        store: Arc<KfrStateStore>,
        bind_addr: SocketAddr,
        display_name: String,
        platform: DevicePlatform,
        passcode: &str,
        assist_enabled: bool,
    ) -> Result<Self> {
        let caps = HostMediaCapabilities {
            codecs: Vec::new(),
            allow_chroma_444: false,
            allow_hdr10: false,
            ..HostMediaCapabilities::default()
        };
        Self::start_with_assist_override(
            store, bind_addr, display_name, platform, passcode, 0, 0, 30, caps,
            SessionPermissions(0), None, None, SendCtx(std::ptr::null_mut()), Some(assist_enabled),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start(
        store: Arc<KfrStateStore>,
        bind_addr: SocketAddr,
        display_name: String,
        platform: DevicePlatform,
        temp_passcode: &str,
        native_w: u32,
        native_h: u32,
        max_fps: u16,
        capabilities: HostMediaCapabilities,
        permissions: SessionPermissions,
        on_input: Option<KfrMediaInputCb>,
        on_session: Option<KfrMediaHostSessionCb>,
        user_ctx: SendCtx,
    ) -> Result<Self> {
        Self::start_with_assist_override(store, bind_addr, display_name, platform, temp_passcode, native_w, native_h, max_fps, capabilities, permissions, on_input, on_session, user_ctx, None)
    }
}
