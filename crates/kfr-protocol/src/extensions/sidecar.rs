//! Reliable Sidecar contracts for lazy clipboard offers and resumable transfers.

use serde::{Deserialize, Serialize};

pub const SIDECAR_ALPN: &[u8] = b"kfr-sidecar-v1";

/// The first frame on each Sidecar bidirectional stream.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", content = "payload", rename_all = "snake_case")]
pub enum SidecarRequest {
    Offer(FileOfferList),
    Pull(FilePullRequest),
    Resume(FileTransferResume),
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
