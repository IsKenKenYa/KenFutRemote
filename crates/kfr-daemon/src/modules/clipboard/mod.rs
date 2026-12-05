//! Session-scoped clipboard offers over the reliable QUIC Sidecar.

mod quic;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, ensure};
use kfr_core::extensions::clipboard::Clipboard;
use kfr_core::extensions::file_transfer::FileTransfer;
use kfr_protocol::extensions::sidecar::{
    FileOfferList, FilePullRequest, FileTransferDescriptor, FileTransferResume, SidecarRequest,
};
use quinn::{Connection, RecvStream, SendStream};
use tokio::task::JoinSet;

use super::file_transfer::{IncomingFile, SourceFile, send_file};
pub use quic::{SIDECAR_ALPN, client_endpoint, server_endpoint};
pub(super) use quic::{read_frame, write_frame};

const MAX_OFFER_FILES: usize = 1024;
// Leave room for the token's escaped JSON representation in a 4 KiB descriptor.
const MAX_TOKEN_BYTES: usize = 512;
// The core caps checkpoints at 1 MiB of bitmap bytes, each up to four JSON bytes.
const MAX_REQUEST_BYTES: usize = 4 * 1024 * 1024 + 4096;

pub struct Sidecar {
    local: Arc<Mutex<LocalOffers>>,
    remote: Arc<Mutex<RemoteOffers>>,
}

struct Offers {
    clipboard: Clipboard,
    latest: Option<FileOfferList>,
}

impl Offers {
    fn new(session_token: String) -> Self {
        Self {
            clipboard: Clipboard::new(session_token),
            latest: None,
        }
    }

    fn publish(&mut self, offer: FileOfferList) -> Result<()> {
        ensure!(
            offer.files.len() <= MAX_OFFER_FILES,
            "too many Sidecar files"
        );
        // An acknowledgment can be lost after the offer was applied.
        if self.latest.as_ref() != Some(&offer) {
            self.clipboard.publish(offer.clone())?;
            self.latest = Some(offer);
        }
        Ok(())
    }
}

struct LocalOffers {
    offers: Offers,
    files: HashMap<u64, SourceFile>,
}

struct RemoteOffers {
    offers: Offers,
    active: HashSet<(u64, u64, u64)>,
}

impl Sidecar {
    /// Use the token assigned to this peer by the authenticated session.
    /// Keep the Sidecar across reconnects to resume outstanding pulls.
    pub fn new(session_token: String) -> Result<Self> {
        ensure!(
            !session_token.is_empty() && session_token.len() <= MAX_TOKEN_BYTES,
            "invalid Sidecar session token length"
        );
        Ok(Self {
            local: Arc::new(Mutex::new(LocalOffers {
                offers: Offers::new(session_token.clone()),
                files: HashMap::new(),
            })),
            remote: Arc::new(Mutex::new(RemoteOffers {
                offers: Offers::new(session_token),
                active: HashSet::new(),
            })),
        })
    }

    /// Accept peer requests until the connection closes. Run on both peers
    /// when both can publish and pull. The endpoint limits in-flight streams.
    pub async fn serve(&self, connection: &Connection) -> Result<()> {
        quic::check_alpn(connection)?;
        let mut streams = JoinSet::new();
        loop {
            tokio::select! {
                stream = connection.accept_bi(), if streams.len() < quic::MAX_STREAMS as usize => {
                    let Ok((mut send, recv)) = stream else { break };
                    let local = Arc::clone(&self.local);
                    let remote = Arc::clone(&self.remote);
                    streams.spawn(async move {
                        if let Err(error) = serve_stream(local, remote, &mut send, recv).await {
                            let _ = send.reset(1u8.into());
                            tracing::debug!(%error, "Sidecar request failed");
                        }
                    });
                }
                _ = streams.join_next(), if !streams.is_empty() => {}
                _ = connection.closed() => break,
            }
        }
        Ok(())
    }

    /// Publish metadata only. Source paths are supplied by the local caller
    /// and must stay immutable for the life of this offer, including resumes.
    pub async fn publish(
        &self,
        connection: &Connection,
        offer: FileOfferList,
        paths: HashMap<u64, PathBuf>,
    ) -> Result<()> {
        quic::check_alpn(connection)?;
        ensure!(
            offer.files.len() <= MAX_OFFER_FILES && paths.len() == offer.files.len(),
            "invalid Sidecar source count"
        );
        let mut files = HashMap::with_capacity(paths.len());
        for file in &offer.files {
            let path = paths
                .get(&file.file_id)
                .context("missing Sidecar source path")?;
            files.insert(file.file_id, SourceFile::new(path, file.size_bytes).await?);
        }
        let frame = quic::encode_frame(&SidecarRequest::Offer(offer.clone()), MAX_REQUEST_BYTES)?;
        {
            let mut local = self.local.lock().unwrap();
            if local.offers.latest.as_ref() == Some(&offer) {
                ensure!(
                    local.files == files,
                    "Sidecar source changed within a revision"
                );
            } else {
                local.offers.publish(offer)?;
                local.files = files;
            }
        }
        let mut recv = request(connection, &frame).await?;
        quic::expect_end(&mut recv).await
    }

    pub fn remote_offer(&self) -> Option<FileOfferList> {
        self.remote.lock().unwrap().offers.latest.clone()
    }

    /// Begin a lazy pull into a new, empty destination. Returns `None` if
    /// the file already has a pending pull or has been materialized.
    pub async fn pull(
        &self,
        connection: &Connection,
        file_id: u64,
    ) -> Result<Option<IncomingFile>> {
        quic::check_alpn(connection)?;
        let active = {
            let mut remote = self.remote.lock().unwrap();
            let Some(pull) = remote.offers.clipboard.request_file(file_id)? else {
                return Ok(None);
            };
            ActivePull::reserve(&self.remote, &mut remote, pull, true)?
        };
        let frame = quic::encode_frame(
            &SidecarRequest::Pull(active.pull.clone()),
            MAX_REQUEST_BYTES,
        )?;
        let recv = request(connection, &frame).await?;
        Ok(Some(IncomingFile::open(recv, active, None).await?))
    }

    /// Continue the same pending attempt into its existing destination.
    pub async fn resume(
        &self,
        connection: &Connection,
        checkpoint: FileTransferResume,
    ) -> Result<IncomingFile> {
        quic::check_alpn(connection)?;
        let progress = FileTransfer::resume(checkpoint.descriptor.clone(), checkpoint.clone())?;
        let active = {
            let mut remote = self.remote.lock().unwrap();
            remote
                .offers
                .clipboard
                .validate_transfer(progress.descriptor())?;
            ActivePull::reserve(
                &self.remote,
                &mut remote,
                checkpoint.descriptor.pull.clone(),
                false,
            )?
        };
        let frame = quic::encode_frame(&SidecarRequest::Resume(checkpoint), MAX_REQUEST_BYTES)?;
        let recv = request(connection, &frame).await?;
        IncomingFile::open(recv, active, Some(progress)).await
    }

    /// Abandon a pending attempt once its stream handle has been dropped.
    pub fn cancel_pull(&self, pull: &FilePullRequest) -> Result<()> {
        let mut remote = self.remote.lock().unwrap();
        ensure!(
            !remote.active.contains(&pull_key(pull)),
            "Sidecar pull is active"
        );
        Ok(remote.offers.clipboard.finish_pull(pull, false)?)
    }
}

async fn request(connection: &Connection, frame: &[u8]) -> Result<RecvStream> {
    let (mut send, recv) = quic::with_timeout(connection.open_bi()).await??;
    quic::with_timeout(send.write_all(frame)).await??;
    send.finish()?;
    Ok(recv)
}

async fn serve_stream(
    local: Arc<Mutex<LocalOffers>>,
    remote: Arc<Mutex<RemoteOffers>>,
    send: &mut SendStream,
    mut recv: RecvStream,
) -> Result<()> {
    let request = read_frame(&mut recv, MAX_REQUEST_BYTES)
        .await?
        .context("missing Sidecar request")?;
    quic::expect_end(&mut recv).await?;
    match request {
        SidecarRequest::Offer(offer) => remote.lock().unwrap().offers.publish(offer)?,
        SidecarRequest::Pull(pull) => serve_file(&local, send, pull, None).await?,
        SidecarRequest::Resume(checkpoint) => {
            serve_file(
                &local,
                send,
                checkpoint.descriptor.pull.clone(),
                Some(checkpoint),
            )
            .await?;
        }
        SidecarRequest::FsListRoots { .. }
        | SidecarRequest::FsListDir { .. }
        | SidecarRequest::FsReadChunk { .. }
        | SidecarRequest::FsWriteChunk { .. }
        | SidecarRequest::ClipboardStage { .. }
        | SidecarRequest::ClipboardMaterialize { .. }
        | SidecarRequest::TerminalOpen { .. } => {
            anyhow::bail!("unified sidecar request must be sent to :52888 unified endpoint");
        }
    }
    send.finish()?;
    Ok(())
}

async fn serve_file(
    local: &Mutex<LocalOffers>,
    send: &mut SendStream,
    pull: FilePullRequest,
    checkpoint: Option<FileTransferResume>,
) -> Result<()> {
    ensure!(pull.attempt_id != 0, "missing Sidecar pull attempt");
    let (file, size) = {
        let local = local.lock().unwrap();
        let offer = local.offers.clipboard.offered_file(&pull)?;
        (local.files[&offer.file_id].clone(), offer.size_bytes)
    };
    send_file(send, file, pull, size, checkpoint).await
}

fn pull_key(pull: &FilePullRequest) -> (u64, u64, u64) {
    (pull.revision, pull.file_id, pull.attempt_id)
}

/// Reserves a single receiving stream for an attempt, releasing it on disconnect.
pub(super) struct ActivePull {
    remote: Arc<Mutex<RemoteOffers>>,
    pub(super) pull: FilePullRequest,
    pub(super) cancel_on_drop: bool,
}

impl ActivePull {
    fn reserve(
        state: &Arc<Mutex<RemoteOffers>>,
        remote: &mut RemoteOffers,
        pull: FilePullRequest,
        cancel_on_drop: bool,
    ) -> Result<Self> {
        ensure!(
            remote.active.insert(pull_key(&pull)),
            "Sidecar pull is active"
        );
        Ok(Self {
            remote: Arc::clone(state),
            pull,
            cancel_on_drop,
        })
    }

    pub(super) fn with_current<T>(
        &self,
        descriptor: &FileTransferDescriptor,
        action: impl FnOnce(&mut Clipboard) -> Result<T>,
    ) -> Result<T> {
        ensure!(
            descriptor.pull == self.pull,
            "unexpected Sidecar pull descriptor"
        );
        let mut remote = self.remote.lock().unwrap();
        let clipboard = &mut remote.offers.clipboard;
        clipboard.validate_transfer(descriptor)?;
        action(clipboard)
    }
}

impl Drop for ActivePull {
    fn drop(&mut self) {
        let mut remote = self.remote.lock().unwrap();
        remote.active.remove(&pull_key(&self.pull));
        if self.cancel_on_drop {
            let _ = remote.offers.clipboard.finish_pull(&self.pull, false);
        }
    }
}
