//! 已知限制：当前以授权记录中的 device_id 识别会话所有者。临时口令授权尚未校验证书或公钥与
//! device_id 的绑定；永久验签验证了公钥，但信任库尚未交叉核对 device_id。
//! 空值和 unknown 不视为同一所有者。

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use kfr_protocol::extensions::media::MediaRejectReason;
use tokio::{sync::Notify, time::timeout};

const TAKEOVER_TIMEOUT: Duration = Duration::from_millis(800);

pub struct ActiveSession {
    pub session_id: String,
    pub client_device_id: String,
    pub cancel: Arc<Notify>,
    pub started: Instant,
}

pub enum ClaimDecision {
    Accepted,
    Takeover(Arc<Notify>),
    Reject(MediaRejectReason),
}

#[derive(Default)]
pub struct MediaArbitrator {
    active: Mutex<Option<ActiveSession>>,
    released: Notify,
    claim_lock: tokio::sync::Mutex<()>,
}

impl MediaArbitrator {
    pub fn try_claim(
        &self,
        client_id: &str,
        session_id: &str,
        preempt_same_owner: bool,
    ) -> ClaimDecision {
        let Ok(mut active) = self.active.lock() else {
            return ClaimDecision::Reject(MediaRejectReason::HostBusy);
        };
        if let Some(current) = active.as_ref() {
            if preempt_same_owner
                && !client_id.trim().is_empty()
                && client_id != "unknown"
                && current.client_device_id == client_id
            {
                return ClaimDecision::Takeover(current.cancel.clone());
            }
            return ClaimDecision::Reject(MediaRejectReason::HostBusy);
        }
        *active = Some(ActiveSession {
            session_id: session_id.into(),
            client_device_id: client_id.into(),
            cancel: Arc::new(Notify::new()),
            started: Instant::now(),
        });
        ClaimDecision::Accepted
    }

    pub fn release(&self, session_id: &str) {
        if let Ok(mut active) = self.active.lock()
            && active.as_ref().is_some_and(|s| s.session_id == session_id)
        {
            *active = None;
            self.released.notify_waiters();
        }
    }

    pub(super) async fn claim(
        &self,
        client_id: &str,
        session_id: &str,
    ) -> Result<SessionClaim<'_>, MediaRejectReason> {
        // 接管期间保留新会话的注册机会，避免旧会话退出后被第三个连接占用。
        let _claim_lock = self
            .claim_lock
            .try_lock()
            .map_err(|_| MediaRejectReason::HostBusy)?;
        match self.try_claim(client_id, session_id, true) {
            ClaimDecision::Accepted => {}
            ClaimDecision::Reject(reason) => return Err(reason),
            ClaimDecision::Takeover(cancel) => {
                // notify_one 保存尚未开始等待的会话的取消信号。
                cancel.notify_one();
                let wait = async {
                    loop {
                        let notified = self.released.notified();
                        tokio::pin!(notified);
                        notified.as_mut().enable();
                        let still_active = self
                            .active
                            .lock()
                            .map_err(|_| MediaRejectReason::HostBusy)?
                            .as_ref()
                            .is_some_and(|s| Arc::ptr_eq(&s.cancel, &cancel));
                        if !still_active {
                            return Ok(());
                        }
                        notified.await;
                    }
                };
                timeout(TAKEOVER_TIMEOUT, wait)
                    .await
                    .map_err(|_| MediaRejectReason::HostBusy)??;
                // 旧会话的回调和发送通道清理完成后才允许新会话注册。
                if !matches!(
                    self.try_claim(client_id, session_id, false),
                    ClaimDecision::Accepted
                ) {
                    return Err(MediaRejectReason::HostBusy);
                }
            }
        }
        let cancel = self
            .active
            .lock()
            .map_err(|_| MediaRejectReason::HostBusy)?
            .as_ref()
            .filter(|s| s.session_id == session_id)
            .map(|s| s.cancel.clone())
            .ok_or(MediaRejectReason::HostBusy)?;
        Ok(SessionClaim {
            arbitrator: self,
            session_id: session_id.into(),
            cancel,
        })
    }
}

pub(super) struct SessionClaim<'a> {
    arbitrator: &'a MediaArbitrator,
    session_id: String,
    pub cancel: Arc<Notify>,
}

impl Drop for SessionClaim<'_> {
    fn drop(&mut self) {
        self.arbitrator.release(&self.session_id);
    }
}
