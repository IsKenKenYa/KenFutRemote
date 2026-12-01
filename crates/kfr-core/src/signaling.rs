//! Client control-plane boundary. A platform adapter owns I/O and serializes
//! calls; a binding layer can export owned copies of the borrowed directory lists.

use kfr_protocol::auth::{DeviceRecord, DeviceShare};
use kfr_protocol::stream::CaptureSettingRequest;

use crate::session::Session;
pub use crate::session::{ConnectCommand, SessionError, SessionEvent, SessionSnapshot, SessionState};

/// A device listed for the current user through a friend share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FriendSharedDevice {
    pub device: DeviceRecord,
    pub share: DeviceShare,
}

/// In-memory commands and snapshots; does not perform authorization or network I/O.
#[derive(Debug, Default)]
pub struct CoreController {
    devices: Vec<DeviceRecord>,
    friend_shared_devices: Vec<FriendSharedDevice>,
    session: Session,
}

impl CoreController {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces the directory snapshot supplied by signaling.
    pub fn replace_directory(
        &mut self,
        devices: Vec<DeviceRecord>,
        friend_shared_devices: Vec<FriendSharedDevice>,
    ) {
        self.devices = devices;
        self.friend_shared_devices = friend_shared_devices;
    }

    pub fn list_devices(&self) -> &[DeviceRecord] {
        &self.devices
    }

    pub fn list_friend_shared_devices(&self) -> &[FriendSharedDevice] {
        &self.friend_shared_devices
    }

    pub fn connect(&mut self, command: ConnectCommand) -> Result<(), SessionError> {
        self.session.connect(command)
    }

    pub fn disconnect(&mut self) {
        self.session.disconnect();
    }

    pub fn session_snapshot(&self) -> SessionSnapshot {
        self.session.snapshot()
    }

    pub fn connection(&self) -> Option<&ConnectCommand> {
        self.session.connection()
    }

    pub fn apply_session_event(
        &mut self,
        session_id: &str,
        event: SessionEvent,
    ) -> Result<(), SessionError> {
        self.session.apply_event(session_id, event)
    }

    pub fn update_capture_settings(
        &mut self,
        request: CaptureSettingRequest,
    ) -> Result<(), SessionError> {
        self.session.update_capture_settings(request)
    }
}
