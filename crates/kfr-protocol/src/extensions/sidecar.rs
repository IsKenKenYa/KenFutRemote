//! Reliable Sidecar contracts for clipboard, file transfer, terminal and TCP forwarding.

use serde::{Deserialize, Serialize};

pub const SIDECAR_ALPN: &[u8] = b"kfr-sidecar-v2";
pub const PORT_FORWARD_ALPN: &[u8] = b"kfr-portfwd-v1";

/// The first frame on each Sidecar bidirectional stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "payload", rename_all = "snake_case")]
pub enum SidecarRequest {
    FsListRoots {
        session_id: String,
    },
    FsListDir {
        session_id: String,
        path: String,
        #[serde(default)]
        include_hidden: bool,
    },
    FsReadChunk {
        session_id: String,
        path: String,
        offset: u64,
        length: u32,
    },
    FsWriteChunk {
        session_id: String,
        path: String,
        offset: u64,
        /// JSON 行后紧跟这么多原始字节，最后是 QUIC FIN。
        byte_len: u32,
        #[serde(default)]
        truncate: bool,
    },
    ClipboardStage {
        session_id: String,
        offer: FileOfferList,
    },
    ClipboardMaterialize {
        session_id: String,
        pull: FilePullRequest,
        /// JSON 行后紧跟这么多原始字节，最后是 QUIC FIN。
        byte_len: u32,
        target_dir: String,
    },
    TerminalOpen {
        session_id: String,
        request: TerminalOpenRequest,
    },
}

impl SidecarRequest {
    pub fn session_id(&self) -> &str {
        match self {
            Self::FsListRoots { session_id }
            | Self::FsListDir { session_id, .. }
            | Self::FsReadChunk { session_id, .. }
            | Self::FsWriteChunk { session_id, .. }
            | Self::ClipboardStage { session_id, .. }
            | Self::ClipboardMaterialize { session_id, .. }
            | Self::TerminalOpen { session_id, .. } => session_id,
        }
    }
}

/// File or directory entry returned by `FsListDir`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarFsEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub size_bytes: u64,
    pub modified_unix_secs: u64,
}

/// Root volume / drive entry returned by `FsListRoots`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarRootVolume {
    pub label: String,
    pub path: String,
}

/// Response sent on a Sidecar bidirectional stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "payload", rename_all = "snake_case")]
pub enum SidecarResponse {
    Roots {
        volumes: Vec<SidecarRootVolume>,
    },
    DirEntries {
        path: String,
        entries: Vec<SidecarFsEntry>,
    },
    FileChunk {
        offset: u64,
        /// JSON 行后紧跟这么多原始字节，最后是 QUIC FIN。
        byte_len: u32,
        total_bytes: u64,
        eof: bool,
    },
    WriteAck {
        bytes_written: u64,
    },
    ClipboardStaged {
        revision: u64,
        marker_path: Option<String>,
    },
    ClipboardMaterialized {
        final_path: String,
    },
    TerminalReady {
        session_id: String,
        cols: u16,
        rows: u16,
    },
    Error {
        code: String,
        message: String,
    },
}

/// Bidirectional framed message on an established remote PTY Sidecar stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "payload", rename_all = "snake_case")]
pub enum TerminalStreamFrame {
    Input { data: Vec<u8> },
    Resize(TerminalResize),
    Output(TerminalOutput),
    Exit(TerminalExit),
    Close,
    Error { message: String },
}

/// Authenticated handshake header for `PORT_FORWARD_ALPN` streams on `:52888`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortForwardOpen {
    pub session_id: String,
    pub rule: PortForwardRule,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileOfferDescriptor {
    pub file_id: u64,
    pub relative_path: String,
    #[serde(alias = "size")]
    pub size_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
}

/// Clipboard metadata published when the user copies files. Contents are
/// transferred only after a pull request for a file in this revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileOfferList {
    pub session_token: String,
    pub revision: u64,
    pub files: Vec<FileOfferDescriptor>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilePullRequest {
    pub session_token: String,
    pub revision: u64,
    pub file_id: u64,
    /// Monotonic per-file pull attempt counter preventing a late completion from an earlier
    /// failed attempt from overwriting an active retry.
    #[serde(default)]
    pub attempt_id: u64,
}

/// Every chunk starts at a multiple of `chunk_size`. The final chunk may be
/// shorter. The descriptor identifies a single immutable offered file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileTransferDescriptor {
    #[serde(flatten)]
    pub pull: FilePullRequest,
    pub size_bytes: u64,
    pub chunk_size: u32,
}

/// A chunk on the stream associated with its transfer descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileTransferChunk {
    pub offset: u64,
    pub crc32: u32,
    pub data: Vec<u8>,
}

/// Bit 0 of byte 0 is chunk 0. A set bit means the full chunk was verified
/// and written. Padding bits in the last byte must be zero.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileTransferResume {
    pub descriptor: FileTransferDescriptor,
    pub bitmap: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalOpenRequest {
    pub session_id: String,
    pub cols: u16,
    pub rows: u16,
    #[serde(default)]
    pub allow_nested: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalResize {
    pub cols: u16,
    pub rows: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalOutput {
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalExit {
    pub code: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortForwardRule {
    pub id: String,
    pub local_bind: String,
    pub remote_host: String,
    pub remote_port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortForwardStatus {
    pub id: String,
    pub active: bool,
    pub bytes_tx: u64,
    pub bytes_rx: u64,
    pub error: Option<String>,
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{from_value, json, to_value};

    fn round_trip<T>(wire: serde_json::Value, expected: T)
    where
        T: serde::de::DeserializeOwned + Serialize + PartialEq + std::fmt::Debug,
    {
        assert_eq!(from_value::<T>(wire.clone()).unwrap(), expected);
        assert_eq!(to_value(expected).unwrap(), wire);
    }

    #[test]
    fn terminal_wire_preserves_binary_output_and_signed_exit_code() {
        let request = TerminalOpenRequest {
            session_id: "terminal-1".into(),
            cols: 80,
            rows: 24,
            allow_nested: false,
        };
        assert_eq!(
            from_value::<TerminalOpenRequest>(
                json!({"session_id":"terminal-1","cols":80,"rows":24})
            )
            .unwrap(),
            request
        );
        round_trip(
            json!({"session_id":"terminal-1","cols":80,"rows":24,"allow_nested":false}),
            request,
        );
        round_trip(
            json!({"cols":120,"rows":40}),
            TerminalResize {
                cols: 120,
                rows: 40,
            },
        );
        round_trip(
            json!({"data":[0,27,255]}),
            TerminalOutput {
                data: vec![0, 27, 255],
            },
        );
        round_trip(json!({"code":-15}), TerminalExit { code: -15 });
    }

    #[test]
    fn forwarding_wire_preserves_bind_target_counters_and_error() {
        round_trip(
            json!({"id":"ssh","local_bind":"[::1]:2222","remote_host":"host.test","remote_port":22}),
            PortForwardRule {
                id: "ssh".into(),
                local_bind: "[::1]:2222".into(),
                remote_host: "host.test".into(),
                remote_port: 22,
            },
        );
        round_trip(
            json!({"id":"ssh","active":false,"bytes_tx":u64::MAX,"bytes_rx":42,"error":"closed"}),
            PortForwardStatus {
                id: "ssh".into(),
                active: false,
                bytes_tx: u64::MAX,
                bytes_rx: 42,
                error: Some("closed".into()),
            },
        );
    }

    #[test]
    fn offer_contains_metadata_and_accepts_existing_descriptors() {
        let legacy =
            json!({"file_id": 7, "relative_path": "reports/summary.txt", "size_bytes": 12});
        let file: FileOfferDescriptor = from_value(legacy.clone()).unwrap();
        assert_eq!(file.mime, None);
        assert_eq!(to_value(&file).unwrap(), legacy);

        let offer = FileOfferList {
            session_token: "session".into(),
            revision: 5,
            files: vec![FileOfferDescriptor {
                mime: Some("text/plain".into()),
                ..file
            }],
        };
        let wire = to_value(&offer).unwrap();
        assert_eq!(wire["files"][0]["mime"], "text/plain");
        assert!(wire["files"][0].get("data").is_none());
        assert_eq!(from_value::<FileOfferList>(wire).unwrap(), offer);
    }

    #[test]
    fn pull_transfer_chunk_and_resume_round_trip() {
        let pull = FilePullRequest {
            session_token: "session".into(),
            revision: 5,
            file_id: 7,
            attempt_id: 1,
        };
        assert_eq!(
            to_value(&pull).unwrap(),
            json!({"session_token": "session", "revision": 5, "file_id": 7, "attempt_id": 1})
        );
        let descriptor = FileTransferDescriptor {
            pull,
            size_bytes: 19,
            chunk_size: 8,
        };
        let resume = FileTransferResume {
            descriptor,
            bitmap: vec![0b101],
        };
        let wire = to_value(&resume).unwrap();
        assert_eq!(wire["descriptor"]["file_id"], 7);
        assert_eq!(wire["descriptor"]["chunk_size"], 8);
        assert_eq!(wire["bitmap"], json!([5]));
        assert_eq!(from_value::<FileTransferResume>(wire).unwrap(), resume);

        let chunk = FileTransferChunk {
            offset: 16,
            crc32: 42,
            data: vec![1, 2, 3],
        };
        let wire = to_value(&chunk).unwrap();
        assert_eq!(wire["offset"], 16);
        assert_eq!(wire["crc32"], 42);
        assert_eq!(from_value::<FileTransferChunk>(wire).unwrap(), chunk);
    }
}
