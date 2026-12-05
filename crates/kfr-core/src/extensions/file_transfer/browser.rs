// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) RustDesk Authors (AGPL-3.0)
// Adapted from RustDesk (src/client/file_trait.rs & src/ipc/fs.rs, commit e78e6ab, AGPL-3.0).

//! 跨平台目录树遍历、卷/盘符枚举与分块读取辅助，供双栏文件传输面板与 Sidecar 协议共用。

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use super::{FileTransferChunk, crc32};

/// 文件或目录条目元数据。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FsEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub size_bytes: u64,
    pub modified_unix_secs: u64,
}

/// 根目录 / 驱动器 / 卷信息。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RootVolume {
    pub label: String,
    pub path: String,
}

/// 枚举当前系统的根目录与挂载卷（macOS `/Volumes` + `$HOME`，Windows 盘符，Linux `/` + `$HOME`）。
pub fn list_root_volumes() -> Vec<RootVolume> {
    let mut volumes = Vec::new();
    #[cfg(windows)]
    {
        for letter in b'A'..=b'Z' {
            let root = format!("{}:\\", letter as char);
            if Path::new(&root).exists() {
                volumes.push(RootVolume {
                    label: format!("本地磁盘 ({}:)", letter as char),
                    path: root,
                });
            }
        }
    }
    #[cfg(unix)]
    {
        if let Ok(home) = std::env::var("HOME")
            && !home.trim().is_empty()
            && Path::new(&home).is_dir()
        {
            volumes.push(RootVolume {
                label: "个人目录".to_owned(),
                path: home,
            });
        }
        volumes.push(RootVolume {
            label: "根目录 (/)".to_owned(),
            path: "/".to_owned(),
        });
        #[cfg(target_os = "macos")]
        if let Ok(entries) = fs::read_dir("/Volumes") {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    let label = entry.file_name().to_string_lossy().into_owned();
                    volumes.push(RootVolume {
                        label,
                        path: p.to_string_lossy().into_owned(),
                    });
                }
            }
        }
    }
    volumes
}

/// 列出指定目录内的所有子目录与文件（目录优先，按名称不区分大小写排序）。
pub fn list_directory(dir: &Path, include_hidden: bool) -> io::Result<Vec<FsEntry>> {
    let mut items = Vec::new();
    for entry in fs::read_dir(dir)? {
        let Ok(entry) = entry else { continue };
        let name = entry.file_name().to_string_lossy().into_owned();
        if !include_hidden && name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        let modified_unix_secs = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        items.push(FsEntry {
            name,
            path: path.to_string_lossy().into_owned(),
            is_dir: meta.is_dir(),
            is_symlink: meta.file_type().is_symlink(),
            size_bytes: if meta.is_dir() { 0 } else { meta.len() },
            modified_unix_secs,
        });
    }
    items.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    Ok(items)
}

/// 递归收集目录树下的普通文件列表（跳过符号链接避免循环），返回 `(相对路径, 绝对路径, 字节数)`。
pub fn walk_files_recursive(root: &Path) -> io::Result<Vec<(String, PathBuf, u64)>> {
    let mut out = Vec::new();
    walk_dir_inner(root, root, &mut out)?;
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

fn walk_dir_inner(
    base: &Path,
    current: &Path,
    out: &mut Vec<(String, PathBuf, u64)>,
) -> io::Result<()> {
    for entry in fs::read_dir(current)? {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            walk_dir_inner(base, &path, out)?;
        } else if meta.is_file() {
            let rel = path
                .strip_prefix(base)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, path, meta.len()));
        }
    }
    Ok(())
}

/// 按偏移量读取单个文件分块并计算 IEEE CRC32，配合 `FileTransfer::write_chunk` 实现断点续传。
pub fn read_file_chunk(path: &Path, offset: u64, chunk_size: u32) -> io::Result<FileTransferChunk> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(offset))?;
    let mut buf = vec![0u8; chunk_size as usize];
    let mut read_total = 0usize;
    while read_total < buf.len() {
        let n = file.read(&mut buf[read_total..])?;
        if n == 0 {
            break;
        }
        read_total += n;
    }
    buf.truncate(read_total);
    let checksum = crc32(&buf);
    Ok(FileTransferChunk {
        offset,
        crc32: checksum,
        data: buf,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extensions::file_transfer::{ChunkStatus, FileTransfer, FileTransferDescriptor};
    use kfr_protocol::extensions::sidecar::FilePullRequest;

    #[test]
    fn walks_directory_and_resumes_chunked_file_copy_with_crc32() {
        let root = std::env::temp_dir().join(format!("kfr-fs-walk-{}", std::process::id()));
        let sub = root.join("nested");
        fs::create_dir_all(&sub).unwrap();
        let src_file = sub.join("payload.bin");
        let payload: Vec<u8> = (0u8..=255).cycle().take(10_000).collect();
        fs::write(&src_file, &payload).unwrap();

        let volumes = list_root_volumes();
        assert!(!volumes.is_empty());

        let entries = list_directory(&root, false).unwrap();
        assert_eq!(entries.len(), 1);
        assert!(entries[0].is_dir);
        assert_eq!(entries[0].name, "nested");

        let walked = walk_files_recursive(&root).unwrap();
        assert_eq!(walked.len(), 1);
        assert_eq!(walked[0].0, "nested/payload.bin");
        assert_eq!(walked[0].2, 10_000);

        // 分块读取 + CRC32 校验 + 断点续传写入验证。
        let desc = FileTransferDescriptor {
            pull: FilePullRequest {
                session_token: "s1".to_owned(),
                revision: 1,
                file_id: 1,
                attempt_id: 1,
            },
            size_bytes: payload.len() as u64,
            chunk_size: 4096,
        };
        let mut transfer = FileTransfer::new(desc.clone()).unwrap();
        let mut dest_buf = io::Cursor::new(Vec::new());
        let first_chunk = read_file_chunk(&src_file, 0, 4096).unwrap();
        assert_eq!(
            transfer.write_chunk(&mut dest_buf, &first_chunk).unwrap(),
            ChunkStatus::Written
        );
        let checkpoint = transfer.checkpoint();

        let mut resumed = FileTransfer::resume(desc, checkpoint).unwrap();
        let remaining: Vec<u64> = resumed.missing_offsets().collect();
        assert_eq!(remaining, vec![4096, 8192]);
        for offset in remaining {
            let chunk = read_file_chunk(&src_file, offset, 4096).unwrap();
            resumed.write_chunk(&mut dest_buf, &chunk).unwrap();
        }
        assert!(resumed.is_complete());
        assert_eq!(dest_buf.into_inner(), payload);

        let _ = fs::remove_dir_all(&root);
    }
}
