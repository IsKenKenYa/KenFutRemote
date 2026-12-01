//! Streaming and checkpointed receive for Sidecar file pulls.

use std::fs::Metadata;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result, ensure};
use kfr_core::extensions::file_transfer::{ChunkStatus, FileTransfer, crc32};
use kfr_protocol::extensions::sidecar::{
    FilePullRequest, FileTransferChunk, FileTransferDescriptor, FileTransferResume,
};
use quinn::{RecvStream, SendStream};
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use super::clipboard::{ActivePull, read_frame, write_frame};

const CHUNK_BYTES: u32 = 64 * 1024;
const MAX_DESCRIPTOR_BYTES: usize = 4096;
const MAX_CHUNK_FRAME_BYTES: usize = CHUNK_BYTES as usize * 4 + 128;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct SourceFile {
    path: PathBuf,
    modified: SystemTime,
}

impl SourceFile {
    pub(super) async fn new(path: &Path, size: u64) -> Result<Self> {
        let metadata = tokio::fs::metadata(path).await?;
        ensure!(
            metadata.is_file() && metadata.len() == size,
            "invalid Sidecar source file"
        );
        Ok(Self {
            path: path.to_owned(),
            modified: metadata.modified()?,
        })
    }

    fn check(&self, metadata: Metadata, size: u64) -> Result<()> {
        ensure!(
            metadata.is_file() && metadata.len() == size && metadata.modified()? == self.modified,
            "Sidecar source changed after publication"
        );
        Ok(())
    }
}

pub(super) async fn send_file(
    send: &mut SendStream,
    source: SourceFile,
    pull: FilePullRequest,
    size: u64,
    checkpoint: Option<FileTransferResume>,
) -> Result<()> {
    let descriptor = FileTransferDescriptor {
        pull,
        size_bytes: size,
        chunk_size: CHUNK_BYTES,
    };
    let transfer = match checkpoint {
        Some(checkpoint) => FileTransfer::resume(descriptor, checkpoint)?,
        None => FileTransfer::new(descriptor)?,
    };
    let mut file = File::open(&source.path).await?;
    source.check(file.metadata().await?, size)?;
    write_frame(send, transfer.descriptor(), MAX_DESCRIPTOR_BYTES).await?;

    let mut chunk = FileTransferChunk {
        offset: 0,
        crc32: 0,
        data: Vec::new(),
    };
    for offset in transfer.missing_offsets() {
        file.seek(SeekFrom::Start(offset)).await?;
        chunk.offset = offset;
        chunk
            .data
            .resize(u64::from(CHUNK_BYTES).min(size - offset) as usize, 0);
        file.read_exact(&mut chunk.data).await?;
        chunk.crc32 = crc32(&chunk.data);
        write_frame(send, &chunk, MAX_CHUNK_FRAME_BYTES).await?;
    }
    source.check(file.metadata().await?, size)
}

pub struct IncomingFile {
    recv: RecvStream,
    active: ActivePull,
    progress: FileTransfer,
    finished: bool,
}

impl IncomingFile {
    pub(super) async fn open(
        mut recv: RecvStream,
        mut active: ActivePull,
        progress: Option<FileTransfer>,
    ) -> Result<Self> {
        let descriptor: FileTransferDescriptor = read_frame(&mut recv, MAX_DESCRIPTOR_BYTES)
            .await?
            .context("missing Sidecar transfer descriptor")?;
        ensure!(
            descriptor.chunk_size > 0 && descriptor.chunk_size <= CHUNK_BYTES,
            "invalid Sidecar chunk size"
        );
        active.with_current(&descriptor, |_| Ok(()))?;
        let progress = match progress {
            Some(progress) => {
                ensure!(
                    progress.descriptor() == &descriptor,
                    "Sidecar resume descriptor changed"
                );
                progress
            }
            None => FileTransfer::new(descriptor)?,
        };
        active.cancel_on_drop = false;
        Ok(Self {
            recv,
            active,
            progress,
            finished: false,
        })
    }

    /// Obtain the verified writes for this destination. Flush the destination
    /// before saving the checkpoint for later use.
    pub fn checkpoint(&self) -> FileTransferResume {
        self.progress.checkpoint()
    }

    /// Write one verified chunk and return its offset. A clean end marks the
    /// file materialized. Keep the destination and checkpoint to resume after
    /// a disconnect. Drop the stream before resuming on another connection.
    pub async fn receive_chunk(&mut self, output: &mut (impl Write + Seek)) -> Result<Option<u64>> {
        if self.finished {
            return Ok(None);
        }
        if let Some(chunk) =
            read_frame::<FileTransferChunk>(&mut self.recv, MAX_CHUNK_FRAME_BYTES).await?
        {
            return self
                .active
                .with_current(&self.progress.descriptor().clone(), |_| {
                    let status = self.progress.write_chunk(output, &chunk)?;
                    ensure!(
                        status == ChunkStatus::Written,
                        "unexpected repeated Sidecar chunk"
                    );
                    Ok(Some(chunk.offset))
                });
        }
        ensure!(
            self.progress.is_complete(),
            "Sidecar transfer ended before all chunks arrived"
        );
        self.active
            .with_current(self.progress.descriptor(), |clipboard| {
                output.flush()?;
                Ok(clipboard.finish_pull(&self.active.pull, true)?)
            })?;
        self.finished = true;
        Ok(None)
    }
}
