//! Single-session M1 lifecycle, driven by results from the transport layer.

use kfr_protocol::signal::TransportTier;
use kfr_protocol::stream::{CaptureSettingRequest, ConnectOptions};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectCommand {
    pub target_device_id: String,
    /// Must carry a unique session ID for this connection attempt.
    pub options: ConnectOptions,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SessionState {
    #[default]
    Idle,
    Dialing,
    Authorizing,
    SelectingRoute(TransportTier),
    Streaming(TransportTier),
    Disconnected,
}

/// Completion events from the control and transport adapter, not UI commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEvent {
    Dialed,
    Authorized,
    RouteReady(TransportTier),
    RouteFailed(TransportTier),
    TransportClosed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSnapshot {
    pub state: SessionState,
    pub session_id: Option<String>,
    pub target_device_id: Option<String>,
    pub capture_settings: Option<CaptureSettingRequest>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum SessionError {
    #[error("operation not allowed in session state {0:?}")]
    InvalidState(SessionState),
    #[error("event does not belong to the current connection attempt")]
    StaleSession,
}

#[derive(Debug, Default)]
pub struct Session {
    state: SessionState,
    connection: Option<ConnectCommand>,
    capture_settings: Option<CaptureSettingRequest>,
}

impl Session {
    pub fn connect(&mut self, command: ConnectCommand) -> Result<(), SessionError> {
        match self.state {
            SessionState::Idle | SessionState::Disconnected => {
                self.connection = Some(command);
                self.state = SessionState::Dialing;
                Ok(())
            }
            state => Err(SessionError::InvalidState(state)),
        }
    }

    pub fn disconnect(&mut self) {
        if self.connection.take().is_some() {
            self.state = SessionState::Disconnected;
            self.capture_settings = None;
        }
    }

    pub fn apply_event(
        &mut self,
        session_id: &str,
        event: SessionEvent,
    ) -> Result<(), SessionError> {
        if !self
            .connection
            .as_ref()
            .is_some_and(|c| c.options.session_id == session_id)
        {
            return Err(SessionError::StaleSession);
        }

        use SessionEvent::*;
        use SessionState::*;
        use TransportTier::*;
        self.state = match (self.state, event) {
            (Dialing, Dialed) => Authorizing,
            (Authorizing, Authorized) => SelectingRoute(L1DirectUdp),
            (SelectingRoute(L1DirectUdp), RouteFailed(L1DirectUdp)) => SelectingRoute(L2QuicRelay),
            (SelectingRoute(L2QuicRelay), RouteFailed(L2QuicRelay)) => {
                SelectingRoute(L3Tls443Fallback)
            }
            (SelectingRoute(current), RouteReady(ready)) if current == ready => {
                self.capture_settings = Some(match current {
                    L1DirectUdp => CaptureSettingRequest::lan_default(),
                    _ => CaptureSettingRequest::relay_default(),
                });
                Streaming(current)
            }
            (_, TransportClosed)
            | (SelectingRoute(L3Tls443Fallback), RouteFailed(L3Tls443Fallback)) => {
                self.disconnect();
                return Ok(());
            }
            (state, _) => return Err(SessionError::InvalidState(state)),
        };
        Ok(())
    }

    /// Stores the desired settings for the active stream. The caller owns any
    /// host negotiation and application of the request.
    pub fn update_capture_settings(
        &mut self,
        request: CaptureSettingRequest,
    ) -> Result<(), SessionError> {
        if !matches!(self.state, SessionState::Streaming(_)) {
            return Err(SessionError::InvalidState(self.state));
        }
        self.capture_settings = Some(request);
        Ok(())
    }

    pub fn connection(&self) -> Option<&ConnectCommand> {
        self.connection.as_ref()
    }

    pub fn snapshot(&self) -> SessionSnapshot {
        SessionSnapshot {
            state: self.state,
            session_id: self
                .connection
                .as_ref()
                .map(|c| c.options.session_id.clone()),
            target_device_id: self
                .connection
                .as_ref()
                .map(|c| c.target_device_id.clone()),
            capture_settings: self.capture_settings.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use kfr_protocol::{PROTOCOL_VERSION, auth::DevicePlatform};

    use super::*;
    use SessionEvent::*;
    use SessionState::*;
    use TransportTier::*;

    fn command(session_id: &str) -> ConnectCommand {
        ConnectCommand {
            target_device_id: "host".into(),
            options: ConnectOptions {
                protocol_version: PROTOCOL_VERSION,
                session_id: session_id.into(),
                client_user_id: "user".into(),
                client_device_id: "client".into(),
                client_platform: DevicePlatform::Macos,
                supported_codecs: vec![],
                feature_manifest: Default::default(),
            },
        }
    }

    #[test]
    fn direct_lifecycle_and_runtime_settings() {
        let mut session = Session::default();
        assert_eq!(session.snapshot().state, Idle);
        session.connect(command("first")).unwrap();
        assert_eq!(session.snapshot().state, Dialing);
        assert_eq!(
            session.connect(command("second")),
            Err(SessionError::InvalidState(Dialing))
        );
        assert_eq!(
            session.apply_event("first", Authorized),
            Err(SessionError::InvalidState(Dialing))
        );
        let mut request = CaptureSettingRequest::lan_default();
        assert_eq!(
            session.update_capture_settings(request.clone()),
            Err(SessionError::InvalidState(Dialing))
        );
        session.apply_event("first", Dialed).unwrap();
        assert_eq!(session.snapshot().state, Authorizing);
        session.apply_event("first", Authorized).unwrap();
        assert_eq!(session.snapshot().state, SelectingRoute(L1DirectUdp));
        session.apply_event("first", RouteReady(L1DirectUdp)).unwrap();
        assert_eq!(session.snapshot().state, Streaming(L1DirectUdp));
        assert_eq!(session.snapshot().capture_settings, Some(request.clone()));
        request.bitrate_kbps = 12_000;
        session.update_capture_settings(request.clone()).unwrap();
        assert_eq!(session.snapshot().capture_settings, Some(request));
        session.disconnect();
        assert_eq!(session.snapshot().state, Disconnected);
        assert_eq!(session.snapshot().capture_settings, None);
        assert_eq!(session.snapshot().session_id, None);
    }

    #[test]
    fn fallback_rejects_late_results_and_disconnects_after_exhaustion() {
        let mut session = Session::default();
        session.connect(command("first")).unwrap();
        session.apply_event("first", Dialed).unwrap();
        session.apply_event("first", Authorized).unwrap();
        session.apply_event("first", RouteFailed(L1DirectUdp)).unwrap();
        assert_eq!(session.snapshot().state, SelectingRoute(L2QuicRelay));
        assert_eq!(
            session.apply_event("first", RouteReady(L1DirectUdp)),
            Err(SessionError::InvalidState(SelectingRoute(L2QuicRelay)))
        );
        session
            .apply_event("first", RouteFailed(L2QuicRelay))
            .unwrap();
        assert_eq!(session.snapshot().state, SelectingRoute(L3Tls443Fallback));
        session
            .apply_event("first", RouteFailed(L3Tls443Fallback))
            .unwrap();
        assert_eq!(session.snapshot().state, Disconnected);
        session.connect(command("second")).unwrap();
        assert_eq!(
            session.apply_event("first", Dialed),
            Err(SessionError::StaleSession)
        );
        session.apply_event("second", TransportClosed).unwrap();
        assert_eq!(session.snapshot().state, Disconnected);
    }
}
