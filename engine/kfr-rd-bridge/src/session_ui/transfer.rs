use super::{FileEntry, FileType, SessionUi, json};

impl SessionUi {
    pub(super) fn rustdesk_transfer_progress(&self, id: i32, finished: u64, total: u64) {
        let progress = {
            let mut transfers = self.transfers.lock().unwrap();
            let progress = transfers.get_mut(&id);
            progress.map(|progress| {
                progress.finished = finished;
                progress.total = progress.total.max(total);
                *progress
            })
        };
        if let Some(progress) = progress {
            self.file_progress(id, progress, false, "");
        }
        if total != 0 {
            self.progress(
                finished
                    .saturating_mul(100)
                    .checked_div(total)
                    .unwrap_or(0)
                    .min(100),
            );
        }
    }


    pub(super) fn rustdesk_job_done(&self, id: i32, file_num: i32) {
        let mut progress = self
            .transfers
            .lock()
            .unwrap()
            .remove(&id)
            .unwrap_or_default();
        progress.file_num = file_num;
        progress.speed = 0.0;
        progress.finished = progress.total.max(progress.finished);
        self.file_progress(id, progress, true, "");
        self.progress(100);
    }


    pub(super) fn rustdesk_job_error(&self, id: i32, error: String, file_num: i32) {
        let mut progress = self
            .transfers
            .lock()
            .unwrap()
            .remove(&id)
            .unwrap_or_default();
        progress.file_num = file_num;
        progress.speed = 0.0;
        self.file_progress(id, progress, true, &error);
        self.events.emit(
            json!({"type": "file_progress", "session_handle": self.handle, "state": "error"}),
        );
    }


    pub(super) fn rustdesk_update_folder_files(
        &self,
        id: i32,
        files: &[FileEntry],
        path: String,
        is_local: bool,
        only_count: bool,
    ) {
        if let Some(job) = self.transfers.lock().unwrap().get_mut(&id) {
            job.total = files
                .iter()
                .fold(0u64, |total, file| total.saturating_add(file.size));
            return;
        }
        if only_count {
            return;
        }
        let windows = if is_local {
            cfg!(windows)
        } else {
            self.telemetry.read().unwrap().peer_platform == "Windows"
        };
        let separator = if windows { '\\' } else { '/' };
        let entries: Vec<_> = files
            .iter()
            .map(|file| {
                let entry_type = file.entry_type.enum_value();
                let is_dir = matches!(
                    entry_type,
                    Ok(FileType::Dir | FileType::DirLink | FileType::DirDrive)
                );
                let entry_path = if windows && entry_type == Ok(FileType::DirDrive) {
                    format!("{}\\", file.name)
                } else if path.is_empty() {
                    file.name.clone()
                } else if path.ends_with(separator) || (windows && path.ends_with('/')) {
                    format!("{path}{}", file.name)
                } else {
                    format!("{path}{separator}{}", file.name)
                };
                json!({
                    "name": file.name, "path": entry_path, "is_dir": is_dir,
                    "size": file.size, "modified": file.modified_time,
                })
            })
            .collect();
        self.events.emit(json!({
            "type": "fs_dir_list", "handle": self.handle, "path": path, "entries": entries,
            "is_local": is_local,
        }));
    }


    pub(super) fn rustdesk_override_file_confirm(
        &self,
        id: i32,
        file_num: i32,
        path: String,
        is_upload: bool,
        is_identical: bool,
    ) {
        self.events.emit(json!({
            "type": "fs_override_confirm", "handle": self.handle, "job_id": id,
            "path": path, "file_num": file_num, "is_upload": is_upload, "is_identical": is_identical,
        }));
    }


    pub(super) fn rustdesk_job_progress(&self, id: i32, file_num: i32, speed: f64, finished: f64) {
        // RustDesk 接着发送整数大小，并通过 transfer_progress 补齐总量。
        if let Some(progress) = self.transfers.lock().unwrap().get_mut(&id) {
            progress.file_num = file_num;
            progress.speed = speed;
            progress.finished = finished as u64;
        }
    }

}
