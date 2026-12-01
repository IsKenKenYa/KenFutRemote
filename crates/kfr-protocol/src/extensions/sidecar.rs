//! Placeholder (M2+): Reliable QUIC Sidecar contracts for text/file clipboard
//! (delayed-materialization Offer/Pull), resumable file transfer, TCP port mapping,
//! remote terminal, and Secure Desktop state notifications.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileOfferDescriptor {
    pub file_id: u64,
    pub relative_path: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SidecarCapability {
    TextClipboard,
    DelayedFileClipboard,
    ResumableFileTransfer,
    TcpPortMapping,
    RemoteTerminal,
}
