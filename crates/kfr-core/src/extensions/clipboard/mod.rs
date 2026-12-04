//! Session-scoped clipboard metadata and lazy pull lifecycle.

pub mod materializer;

use std::collections::{BTreeMap, HashSet};

pub use kfr_protocol::extensions::sidecar::{
    FileOfferDescriptor, FileOfferList, FilePullRequest, FileTransferDescriptor,
};
use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ClipboardError {
    #[error("clipboard message belongs to a different session")]
    WrongSession,
    #[error("clipboard revision is stale or unknown")]
    StaleRevision,
    #[error("clipboard offer contains a duplicate file ID, duplicate path, or invalid path")]
    InvalidOffer,
    #[error("file {0} is absent from the current clipboard offer")]
    UnknownFile(u64),
    #[error("file {0} has no pending pull")]
    PullNotPending(u64),
    #[error("clipboard pull attempt {0} is stale")]
    StaleAttempt(u64),
    #[error("transfer size differs from clipboard offer")]
    SizeMismatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullState {
    Offered,
    Pulling,
    Materialized,
}

struct Entry {
    file: FileOfferDescriptor,
    state: PullState,
    active_attempt_id: u64,
}

pub struct Clipboard {
    session_token: String,
    revision: Option<u64>,
    files: BTreeMap<u64, Entry>,
}

impl Clipboard {
    pub fn new(session_token: String) -> Self {
        Self {
            session_token,
            revision: None,
            files: BTreeMap::new(),
        }
    }

    /// Publishes a newer revision, superseding all pulls of the previous
    /// revision. An empty offer clears the clipboard for this session.
    pub fn publish(&mut self, offer: FileOfferList) -> Result<(), ClipboardError> {
        self.check_session(&offer.session_token)?;
        if self
            .revision
            .is_some_and(|revision| offer.revision <= revision)
        {
            return Err(ClipboardError::StaleRevision);
        }

        let mut files = BTreeMap::new();
        let mut paths = HashSet::new();
        for file in &offer.files {
            if !is_relative_path(&file.relative_path) || !paths.insert(file.relative_path.as_str())
            {
                return Err(ClipboardError::InvalidOffer);
            }
        }
        for file in offer.files {
            let id = file.file_id;
            let entry = Entry {
                file,
                state: PullState::Offered,
                active_attempt_id: 0,
            };
            if files.insert(id, entry).is_some() {
                return Err(ClipboardError::InvalidOffer);
            }
        }
        self.revision = Some(offer.revision);
        self.files = files;
        Ok(())
    }

    pub fn state(&self, file_id: u64) -> Option<PullState> {
        self.files.get(&file_id).map(|entry| entry.state)
    }

    /// Emits a pull only on the first read or paste. A failed pull can be
    /// requested again, and a materialized file can be read locally.
    pub fn request_file(
        &mut self,
        file_id: u64,
    ) -> Result<Option<FilePullRequest>, ClipboardError> {
        let revision = self.revision.ok_or(ClipboardError::UnknownFile(file_id))?;
        let entry = self
            .files
            .get_mut(&file_id)
            .ok_or(ClipboardError::UnknownFile(file_id))?;
        if entry.state != PullState::Offered {
            return Ok(None);
        }
        entry.state = PullState::Pulling;
        entry.active_attempt_id = entry.active_attempt_id.saturating_add(1);
        Ok(Some(FilePullRequest {
            session_token: self.session_token.clone(),
            revision,
            file_id,
            attempt_id: entry.active_attempt_id,
        }))
    }

    /// Resolves a pull at the source against the still-published metadata.
    pub fn offered_file(
        &self,
        request: &FilePullRequest,
    ) -> Result<&FileOfferDescriptor, ClipboardError> {
        Ok(&self.requested_entry(request)?.file)
    }

    /// Checks a transfer descriptor before opening a receive destination.
    pub fn validate_transfer(
        &self,
        descriptor: &FileTransferDescriptor,
    ) -> Result<(), ClipboardError> {
        let entry = self.requested_entry(&descriptor.pull)?;
        if entry.state != PullState::Pulling {
            return Err(ClipboardError::PullNotPending(entry.file.file_id));
        }
        if descriptor.pull.attempt_id != entry.active_attempt_id {
            return Err(ClipboardError::StaleAttempt(descriptor.pull.attempt_id));
        }
        if descriptor.size_bytes != entry.file.size_bytes {
            return Err(ClipboardError::SizeMismatch);
        }
        Ok(())
    }

    /// The receiver reports success after transferring and materializing the
    /// file. A failure makes the offer available for retry.
    pub fn finish_pull(
        &mut self,
        request: &FilePullRequest,
        materialized: bool,
    ) -> Result<(), ClipboardError> {
        self.check_revision(request)?;
        let entry = self
            .files
            .get_mut(&request.file_id)
            .ok_or(ClipboardError::UnknownFile(request.file_id))?;
        if entry.state != PullState::Pulling {
            return Err(ClipboardError::PullNotPending(request.file_id));
        }
        if request.attempt_id != entry.active_attempt_id {
            return Err(ClipboardError::StaleAttempt(request.attempt_id));
        }
        entry.state = if materialized {
            PullState::Materialized
        } else {
            PullState::Offered
        };
        Ok(())
    }

    fn check_session(&self, token: &str) -> Result<(), ClipboardError> {
        if token.is_empty() || token != self.session_token {
            return Err(ClipboardError::WrongSession);
        }
        Ok(())
    }

    fn requested_entry(&self, request: &FilePullRequest) -> Result<&Entry, ClipboardError> {
        self.check_revision(request)?;
        self.files
            .get(&request.file_id)
            .ok_or(ClipboardError::UnknownFile(request.file_id))
    }

    fn check_revision(&self, request: &FilePullRequest) -> Result<(), ClipboardError> {
        self.check_session(&request.session_token)?;
        if self.revision != Some(request.revision) {
            return Err(ClipboardError::StaleRevision);
        }
        Ok(())
    }
}

// Offers use slash-delimited relative paths on every platform.
fn is_relative_path(path: &str) -> bool {
    !path.contains(['\\', ':', '\0'])
        && path
            .split('/')
            .all(|part| !part.is_empty() && !part.ends_with(['.', ' ']))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use crate::extensions::file_transfer::{FileTransfer, FileTransferChunk, crc32};

    use super::*;

    fn offer(revision: u64) -> FileOfferList {
        FileOfferList {
            session_token: "session".into(),
            revision,
            files: vec![FileOfferDescriptor {
                file_id: 23,
                relative_path: "notes/today.txt".into(),
                size_bytes: 3,
                mime: Some("text/plain".into()),
            }],
        }
    }

    #[test]
    fn copy_sends_metadata_and_first_read_pulls_and_materializes_file() {
        let mut source = Clipboard::new("session".into());
        let mut receiver = Clipboard::new("session".into());
        let files = offer(1);
        source.publish(files.clone()).unwrap();
        receiver.publish(files).unwrap();
        assert_eq!(receiver.state(23), Some(PullState::Offered));
        assert_eq!(
            receiver.request_file(8),
            Err(ClipboardError::UnknownFile(8))
        );

        let pull = receiver.request_file(23).unwrap().unwrap();
        let file = source.offered_file(&pull).unwrap();
        assert_eq!(file.relative_path, "notes/today.txt");
        assert_eq!(receiver.request_file(23), Ok(None));
        assert_eq!(receiver.state(23), Some(PullState::Pulling));

        let mut descriptor = FileTransferDescriptor {
            pull: pull.clone(),
            size_bytes: 4,
            chunk_size: 4,
        };
        assert_eq!(
            receiver.validate_transfer(&descriptor),
            Err(ClipboardError::SizeMismatch)
        );
        descriptor.size_bytes = file.size_bytes;
        receiver.validate_transfer(&descriptor).unwrap();
        let mut transfer = FileTransfer::new(descriptor).unwrap();
        let mut output = Cursor::new(Vec::new());
        transfer
            .write_chunk(
                &mut output,
                &FileTransferChunk {
                    offset: 0,
                    crc32: crc32(b"abc"),
                    data: b"abc".to_vec(),
                },
            )
            .unwrap();
        assert!(transfer.is_complete());
        assert_eq!(output.into_inner(), b"abc");
        receiver.finish_pull(&pull, true).unwrap();
        assert_eq!(receiver.state(23), Some(PullState::Materialized));
        assert_eq!(receiver.request_file(23), Ok(None));
        assert_eq!(
            receiver.finish_pull(&pull, true),
            Err(ClipboardError::PullNotPending(23))
        );
    }

    #[test]
    fn retries_failed_pulls_and_rejects_stale_replaced_or_foreign_requests() {
        let mut clipboard = Clipboard::new("session".into());
        clipboard.publish(offer(1)).unwrap();
        let old = clipboard.request_file(23).unwrap().unwrap();
        assert_eq!(old.attempt_id, 1);
        clipboard.finish_pull(&old, false).unwrap();
        let retry = clipboard.request_file(23).unwrap().unwrap();
        assert_eq!(retry.attempt_id, 2);
        // Late completion from attempt #1 must not overwrite active retry #2.
        assert_eq!(
            clipboard.finish_pull(&old, true),
            Err(ClipboardError::StaleAttempt(1))
        );
        assert_eq!(clipboard.state(23), Some(PullState::Pulling));
        assert_eq!(
            clipboard.publish(offer(1)),
            Err(ClipboardError::StaleRevision)
        );
        assert_eq!(clipboard.state(23), Some(PullState::Pulling));

        let mut foreign = offer(2);
        foreign.session_token = "other".into();
        assert_eq!(
            clipboard.publish(foreign),
            Err(ClipboardError::WrongSession)
        );
        clipboard.publish(offer(2)).unwrap();
        let current = clipboard.request_file(23).unwrap().unwrap();
        let foreign = FilePullRequest {
            session_token: "other".into(),
            ..current.clone()
        };
        assert_eq!(
            clipboard.offered_file(&foreign),
            Err(ClipboardError::WrongSession)
        );
        assert_eq!(
            clipboard.offered_file(&old),
            Err(ClipboardError::StaleRevision)
        );
        assert_eq!(
            clipboard.finish_pull(&old, true),
            Err(ClipboardError::StaleRevision)
        );
        assert_eq!(clipboard.state(23), Some(PullState::Pulling));
        clipboard.finish_pull(&current, true).unwrap();

        let mut clear = offer(3);
        clear.files.clear();
        clipboard.publish(clear).unwrap();
        assert_eq!(clipboard.state(23), None);
        assert_eq!(
            clipboard.request_file(23),
            Err(ClipboardError::UnknownFile(23))
        );
    }

    #[test]
    fn rejects_invalid_offers_without_replacing_the_previous_revision() {
        let mut clipboard = Clipboard::new("session".into());
        clipboard.publish(offer(1)).unwrap();
        for path in [
            "",
            ".",
            "..",
            "x/../y",
            "x/./y",
            "/absolute",
            "a//b",
            "x/",
            "x/.. /a",
            "C:/absolute",
            "x\\..\\y",
            "embedded\0nul",
        ] {
            let mut invalid = offer(2);
            invalid.files[0].relative_path = path.into();
            assert_eq!(
                clipboard.publish(invalid),
                Err(ClipboardError::InvalidOffer)
            );
        }
        let mut duplicate = offer(2);
        duplicate.files.push(FileOfferDescriptor {
            relative_path: "other.txt".into(),
            ..duplicate.files[0].clone()
        });
        assert_eq!(
            clipboard.publish(duplicate),
            Err(ClipboardError::InvalidOffer)
        );
        let mut duplicate = offer(2);
        duplicate.files.push(FileOfferDescriptor {
            file_id: 42,
            ..duplicate.files[0].clone()
        });
        assert_eq!(
            clipboard.publish(duplicate),
            Err(ClipboardError::InvalidOffer)
        );
        assert_eq!(clipboard.request_file(23).unwrap().unwrap().revision, 1);
    }
}
