// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) CrossDesk Authors (GPL-3.0-only)
// Adapted from CrossDesk (apps/desktop/src/platform/{macos,windows,linux}/clipboard_file_offer.*, commit cc2ca42, GPL-3.0).

//! 跨平台延迟物化文件剪贴板（复制时仅同步元数据，真正粘贴时再按需拉取并原子写入）。

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::{Clipboard, ClipboardError, FileOfferDescriptor, FileOfferList, FilePullRequest};

static MARKER_SEQ: AtomicU64 = AtomicU64::new(1);

/// 当前平台采用的文件剪贴板延迟物化策略。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileClipboardBackendKind {
    /// macOS：私有 Finder marker 文件 + FSEvents 粘贴检测，避免 Finder 菜单预读触发下载。
    MacOsFinderMarker,
    /// Windows：STA 线程 OLE `IDataObject` / `IStream` 延迟渲染。
    WindowsOleStream,
    /// Linux：本地 staging 或 FUSE 虚拟目录按需物化。
    LinuxStagingOrFuse,
}

impl FileClipboardBackendKind {
    pub fn current() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::MacOsFinderMarker
        }
        #[cfg(target_os = "windows")]
        {
            Self::WindowsOleStream
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            Self::LinuxStagingOrFuse
        }
    }
}

/// 挂起在本地暂存区的延迟物化标记（对应 CrossDesk `PasteState`）。
#[derive(Clone, Debug)]
pub struct StagedFileOfferMarker {
    pub revision: u64,
    pub staging_dir: PathBuf,
    pub marker_path: PathBuf,
    pub token: String,
    pub files: Vec<FileOfferDescriptor>,
}

/// 连接 `Clipboard` 协议状态机与本地文件系统的延迟物化控制器。
pub struct ClipboardFileMaterializer {
    clipboard: Clipboard,
    staging_root: PathBuf,
    active_marker: Option<StagedFileOfferMarker>,
}

impl ClipboardFileMaterializer {
    pub fn new(session_token: String, staging_root: PathBuf) -> Self {
        Self {
            clipboard: Clipboard::new(session_token),
            staging_root,
            active_marker: None,
        }
    }

    pub fn backend_kind(&self) -> FileClipboardBackendKind {
        FileClipboardBackendKind::current()
    }

    pub fn clipboard(&self) -> &Clipboard {
        &self.clipboard
    }

    pub fn clipboard_mut(&mut self) -> &mut Clipboard {
        &mut self.clipboard
    }

    pub fn active_marker(&self) -> Option<&StagedFileOfferMarker> {
        self.active_marker.as_ref()
    }

    /// 接收远端发来的 `FileOfferList`，更新协议状态并在暂存区写入不可猜测的 marker 文件。
    pub fn publish_remote_offer(
        &mut self,
        offer: FileOfferList,
    ) -> Result<Option<StagedFileOfferMarker>, MaterializeError> {
        self.clipboard.publish(offer.clone())?;
        self.cleanup_active_marker();

        if offer.files.is_empty() {
            return Ok(None);
        }

        let token = generate_unguessable_token();
        let staging_dir = self.staging_root.join(format!("kfr-clip-{token}"));
        fs::create_dir_all(&staging_dir)?;

        let marker_name = format!(".kfr-paste-marker-{token}");
        let marker_path = staging_dir.join(marker_name);
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&marker_path)?;
        f.write_all(token.as_bytes())?;
        f.flush()?;

        let marker = StagedFileOfferMarker {
            revision: offer.revision,
            staging_dir,
            marker_path,
            token,
            files: offer.files,
        };
        self.active_marker = Some(marker.clone());
        Ok(Some(marker))
    }

    /// 校验目标目录中出现的 marker 文件确实属于当前会话的粘贴动作，校验通过后删除 marker 并触发按需拉取请求。
    pub fn consume_pasted_marker(
        &mut self,
        observed_marker_path: &Path,
    ) -> Result<Vec<FilePullRequest>, MaterializeError> {
        let Some(active) = self.active_marker.clone() else {
            return Ok(Vec::new());
        };
        // 忽略暂存目录内的原始 marker 自身，只消费用户粘贴到目标目录后的副本。
        if observed_marker_path == active.marker_path {
            return Ok(Vec::new());
        }
        let content = fs::read_to_string(observed_marker_path)?;
        if content != active.token {
            return Ok(Vec::new());
        }
        // 删除目标目录中的标记副本，防止重复文件系统事件二次触发下载。
        fs::remove_file(observed_marker_path)?;

        let mut requests = Vec::with_capacity(active.files.len());
        for file in &active.files {
            if let Some(req) = self.clipboard.request_file(file.file_id)? {
                requests.push(req);
            }
        }
        Ok(requests)
    }

    /// 将远端拉取完成的临时文件原子物化到目标目录，先校验拉取状态与元数据再创建目录写盘，
    /// 写入临时文件落盘后以不覆盖方式发布，永不留下残缺文件或覆盖已有同名文件。
    pub fn materialize_file(
        &mut self,
        pull: &FilePullRequest,
        destination_dir: &Path,
        relative_path: &str,
        bytes: &[u8],
    ) -> Result<PathBuf, MaterializeError> {
        // 先校验当前 pull 是否仍处于本会话最新版本的 Pulling 态且路径与大小匹配，防止迟到请求污染目录。
        let offered = self.clipboard.offered_file(pull)?;
        if offered.relative_path != relative_path {
            return Err(MaterializeError::Clipboard(ClipboardError::InvalidOffer));
        }
        let desc = kfr_protocol::extensions::sidecar::FileTransferDescriptor {
            pull: pull.clone(),
            size_bytes: bytes.len() as u64,
            chunk_size: bytes.len().clamp(1, 65_536) as u32,
        };
        self.clipboard.validate_transfer(&desc)?;

        let safe_rel = sanitize_relative_path(relative_path)?;
        let final_parent = match safe_rel.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => destination_dir.join(parent),
            _ => destination_dir.to_path_buf(),
        };
        fs::create_dir_all(&final_parent)?;

        let file_name = safe_rel
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or(MaterializeError::UnsafeRelativePath)?;
        let placed = write_unique_atomic(&final_parent, file_name, bytes)?;
        self.clipboard.finish_pull(pull, true)?;
        Ok(placed)
    }

    fn cleanup_active_marker(&mut self) {
        if let Some(prev) = self.active_marker.take() {
            let _ = fs::remove_dir_all(prev.staging_dir);
        }
    }
}

impl Drop for ClipboardFileMaterializer {
    fn drop(&mut self) {
        self.cleanup_active_marker();
    }
}

/// 先写入同目录隐藏临时文件并刷盘，再用不覆盖的硬链接发布到唯一文件名，最后清理临时文件。
pub fn write_unique_atomic(
    destination_dir: &Path,
    file_name: &str,
    bytes: &[u8],
) -> io::Result<PathBuf> {
    let tmp_name = format!(".kfr-staging-{}.tmp", generate_unguessable_token());
    let tmp_path = destination_dir.join(tmp_name);
    {
        let mut tmp_file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        if let Err(err) = tmp_file.write_all(bytes).and_then(|()| tmp_file.sync_all()) {
            drop(tmp_file);
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
    }

    let path = Path::new(file_name);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{e}"))
        .unwrap_or_default();

    for attempt in 0..10_000u32 {
        let candidate_name = if attempt == 0 {
            file_name.to_owned()
        } else {
            format!("{stem} ({attempt}){ext}")
        };
        let candidate = destination_dir.join(&candidate_name);
        match publish_exclusive_atomic(&tmp_path, &candidate) {
            Ok(()) => return Ok(candidate),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                let _ = fs::remove_file(&tmp_path);
                return Err(err);
            }
        }
    }
    let _ = fs::remove_file(&tmp_path);
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "unable to reserve a unique filename after 10000 attempts",
    ))
}

/// 平台级排他原子发布（绝不覆盖已有文件，支持 APFS/NTFS/exFAT/NFS）：
/// - macOS：`renamex_np(..., RENAME_EXCL)`；卷不支持排他重命名（`ENOTSUP`）时退回 `hard_link` + `remove_file`
/// - Windows：经扩展长度路径（`\\?\` / `\\?\UNC\`）调用 `MoveFileExW(..., 0)`（不带 `MOVEFILE_REPLACE_EXISTING`）
/// - Linux：`fs::hard_link` + `remove_file`；卷不支持硬链接（`EOPNOTSUPP`）时使用 `renameat2(..., RENAME_NOREPLACE)`
/// - 其他 Unix：`fs::hard_link` + `remove_file`
fn publish_exclusive_atomic(tmp_path: &Path, candidate: &Path) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        const RENAME_EXCL: std::ffi::c_uint = 0x0000_0004;
        unsafe extern "C" {
            fn renamex_np(
                from: *const std::ffi::c_char,
                to: *const std::ffi::c_char,
                flags: std::ffi::c_uint,
            ) -> std::ffi::c_int;
        }
        let from = CString::new(tmp_path.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"))?;
        let to = CString::new(candidate.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"))?;
        let rc = unsafe { renamex_np(from.as_ptr(), to.as_ptr(), RENAME_EXCL) };
        if rc == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Unsupported {
            fs::hard_link(tmp_path, candidate)?;
            let _ = fs::remove_file(tmp_path);
            return Ok(());
        }
        Err(err)
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn MoveFileExW(
                lp_existing_file_name: *const u16,
                lp_new_file_name: *const u16,
                dw_flags: u32,
            ) -> i32;
        }
        fn to_extended_wide(path: &Path) -> io::Result<Vec<u16>> {
            let abs = std::path::absolute(path)?;
            let raw: Vec<u16> = abs.as_os_str().encode_wide().collect();
            let bs = b'\\' as u16;
            let qm = b'?' as u16;
            let dot = b'.' as u16;
            let mut out = if raw.starts_with(&[bs, bs, qm, bs])
                || raw.starts_with(&[bs, bs, dot, bs])
            {
                raw
            } else if let Some(rest) = raw.strip_prefix(&[bs, bs]) {
                let mut unc: Vec<u16> = "\\\\?\\UNC\\".encode_utf16().collect();
                unc.extend_from_slice(rest);
                unc
            } else {
                let mut ext: Vec<u16> = "\\\\?\\".encode_utf16().collect();
                ext.extend_from_slice(&raw);
                ext
            };
            out.push(0);
            Ok(out)
        }
        let from = to_extended_wide(tmp_path)?;
        let to = to_extended_wide(candidate)?;
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } != 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(target_os = "linux")]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        const AT_FDCWD: std::ffi::c_int = -100;
        const RENAME_NOREPLACE: std::ffi::c_uint = 1;
        unsafe extern "C" {
            fn renameat2(
                olddirfd: std::ffi::c_int,
                oldpath: *const std::ffi::c_char,
                newdirfd: std::ffi::c_int,
                newpath: *const std::ffi::c_char,
                flags: std::ffi::c_uint,
            ) -> std::ffi::c_int;
        }
        match fs::hard_link(tmp_path, candidate) {
            Ok(()) => {
                let _ = fs::remove_file(tmp_path);
                Ok(())
            }
            Err(err) if err.kind() == io::ErrorKind::Unsupported => {
                let from = CString::new(tmp_path.as_os_str().as_bytes())
                    .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"))?;
                let to = CString::new(candidate.as_os_str().as_bytes())
                    .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"))?;
                if unsafe {
                    renameat2(
                        AT_FDCWD,
                        from.as_ptr(),
                        AT_FDCWD,
                        to.as_ptr(),
                        RENAME_NOREPLACE,
                    )
                } == 0
                {
                    Ok(())
                } else {
                    Err(io::Error::last_os_error())
                }
            }
            Err(err) => Err(err),
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        fs::hard_link(tmp_path, candidate)?;
        let _ = fs::remove_file(tmp_path);
        Ok(())
    }
}

fn sanitize_relative_path(relative: &str) -> Result<PathBuf, MaterializeError> {
    let mut clean = PathBuf::new();
    for component in Path::new(relative).components() {
        match component {
            Component::Normal(part) => clean.push(part),
            _ => return Err(MaterializeError::UnsafeRelativePath),
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(MaterializeError::UnsafeRelativePath);
    }
    Ok(clean)
}

fn generate_unguessable_token() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let seq = MARKER_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    format!("{pid:x}-{nanos:x}-{seq:x}")
}

#[derive(Debug, thiserror::Error)]
pub enum MaterializeError {
    #[error(transparent)]
    Clipboard(#[from] ClipboardError),
    #[error("文件剪贴板路径不安全")]
    UnsafeRelativePath,
    #[error("文件剪贴板本地 I/O 失败: {0}")]
    Io(#[from] io::Error),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_copy_triggers_lazy_pull_and_unique_atomic_materialization() {
        let root = std::env::temp_dir().join(format!(
            "kfr-clip-test-{}-{}",
            std::process::id(),
            generate_unguessable_token()
        ));
        let staging = root.join("staging");
        let dest = root.join("dest");
        fs::create_dir_all(&dest).unwrap();

        let mut mat = ClipboardFileMaterializer::new("sess-1".to_owned(), staging);
        let offer = FileOfferList {
            session_token: "sess-1".to_owned(),
            revision: 1,
            files: vec![FileOfferDescriptor {
                file_id: 42,
                relative_path: "report.txt".to_owned(),
                size_bytes: 11,
                mime: Some("text/plain".to_owned()),
            }],
        };

        let marker = mat.publish_remote_offer(offer).unwrap().unwrap();
        assert!(marker.marker_path.exists());

        // 原始 marker 本身不会被误当成用户粘贴。
        assert!(mat.consume_pasted_marker(&marker.marker_path).unwrap().is_empty());

        // 模拟 Finder 把 marker 复制到目标目录触发真实粘贴。
        let pasted_marker = dest.join(marker.marker_path.file_name().unwrap());
        fs::copy(&marker.marker_path, &pasted_marker).unwrap();
        let pulls = mat.consume_pasted_marker(&pasted_marker).unwrap();
        assert_eq!(pulls.len(), 1);
        assert_eq!(pulls[0].file_id, 42);
        assert!(!pasted_marker.exists(), "marker copy must be cleaned up before download");

        // 预先放一个同名文件，验证物化绝不覆盖已有文件。
        fs::write(dest.join("report.txt"), b"existing").unwrap();
        let written = mat
            .materialize_file(&pulls[0], &dest, "report.txt", b"hello world")
            .unwrap();
        assert_eq!(written.file_name().unwrap().to_string_lossy(), "report (1).txt");
        assert_eq!(fs::read(&written).unwrap(), b"hello world");
        assert_eq!(fs::read(dest.join("report.txt")).unwrap(), b"existing");

        drop(mat);
        let _ = fs::remove_dir_all(&root);
    }
}
