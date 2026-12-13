use std::path::Path;

use base::{
    fs,
    message_proto::{FileAction, FileRemoveDir, Message, ReadDir},
};
use librustdesk::{Data, InvokeUiSession};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

use super::{Command, Connection, Mode};
use crate::{
    config::STATE,
    ffi::{INVALID, UNAVAILABLE},
};

#[derive(Deserialize)]
struct Directory {
    path: String,
    #[serde(default = "remote_by_default")]
    is_remote: bool,
    #[serde(default)]
    include_hidden: bool,
}

#[derive(Deserialize)]
struct Transfer {
    path: String,
    to: String,
    #[serde(default)]
    include_hidden: bool,
}

#[derive(Deserialize)]
struct Remove {
    path: String,
    #[serde(default = "remote_by_default")]
    is_remote: bool,
    #[serde(default)]
    is_dir: bool,
}

#[derive(Deserialize)]
struct Job {
    job_id: i32,
}

#[derive(Deserialize)]
struct Override {
    job_id: i32,
    file_num: i32,
    need_override: bool,
    #[serde(default)]
    remember: bool,
    is_upload: bool,
}

#[derive(Deserialize)]
struct Terminal {
    terminal_id: i32,
}

#[derive(Deserialize)]
struct TerminalInput {
    terminal_id: i32,
    data: String,
}

#[derive(Deserialize)]
struct TerminalSize {
    terminal_id: i32,
    rows: u16,
    cols: u16,
}

impl Connection {
    pub(crate) fn send_files(&self, paths: &str) -> Command {
        if paths.len() > 64 * 1024 {
            return Err(INVALID);
        }
        let paths: Vec<String> = serde_json::from_str(paths).map_err(|_| INVALID)?;
        if paths.is_empty() || paths.len() > 64 {
            return Err(INVALID);
        }
        self.command(|| {
            self.require_files()?;
            let directory = self.session.get_option("remote_dir".to_owned());
            let separator = self.session.get_path_sep(true);
            let jobs = paths
                .into_iter()
                .map(|path| {
                    let source = Path::new(&path);
                    if !source.is_absolute() || path.contains('\0') {
                        return Err(INVALID);
                    }
                    let name = source
                        .file_name()
                        .and_then(|name| name.to_str())
                        .ok_or(INVALID)?;
                    if name.contains(['/', '\\', ':']) {
                        return Err(INVALID);
                    }
                    let dest = if directory.is_empty() {
                        name.to_owned()
                    } else {
                        format!(
                            "{}{separator}{name}",
                            directory.trim_end_matches(['/', '\\'])
                        )
                    };
                    Ok((path, dest))
                })
                .collect::<Result<Vec<_>, i32>>()?;
            for (path, dest) in jobs {
                self.send_transfer(path, dest, false, false)?;
            }
            Ok(())
        })
    }

    pub(crate) fn submit_2fa(&self, code: &str, trust_device: bool) -> Command {
        if code.len() != 6 || !code.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(INVALID);
        }
        self.command(|| {
            if self.session.ui_handler.connected() {
                return Err(UNAVAILABLE);
            }
            self.session
                .send2fa(code.to_owned(), trust_device)
                .then_some(())
                .ok_or(UNAVAILABLE)
        })
    }

    pub(crate) fn fs_call(&self, op: &str, parameters: &str) -> Result<Value, i32> {
        self.command(|| {
            self.require_files()?;
            let ui = &self.session.ui_handler;
            let (job, command) = match op {
                "read_dir" => {
                    let Directory {
                        path,
                        is_remote,
                        include_hidden,
                    } = parse(parameters)?;
                    check_path(&path, is_remote, true)?;
                    self.read_directory(path, is_remote, include_hidden)?;
                    return Ok(json!({"ok": true}));
                }
                "upload" | "download" => {
                    let Transfer {
                        path,
                        to,
                        include_hidden,
                    } = parse(parameters)?;
                    let is_remote = op == "download";
                    check_path(&path, is_remote, false)?;
                    check_path(&to, !is_remote, false)?;
                    let id = self.send_transfer(path, to, include_hidden, is_remote)?;
                    return Ok(json!({"ok": true, "job_id": id}));
                }
                "create_dir" => {
                    let Directory {
                        path, is_remote, ..
                    } = parse(parameters)?;
                    check_path(&path, is_remote, false)?;
                    let id = ui.next_job();
                    (id, Data::CreateDir((id, path, is_remote)))
                }
                "remove" => {
                    let Remove {
                        path,
                        is_remote,
                        is_dir,
                    } = parse(parameters)?;
                    check_path(&path, is_remote, false)?;
                    let id = ui.next_job();
                    if is_dir && !is_remote {
                        let ui = ui.clone();
                        runtime()?.spawn_blocking(move || {
                            if let Err(error) = std::fs::remove_dir(path) {
                                ui.job_error(id, error.to_string(), 0);
                            } else {
                                ui.job_done(id, 0);
                            }
                        });
                        return Ok(json!({"ok": true, "job_id": id}));
                    }
                    let command = if is_dir {
                        let mut action = FileAction::new();
                        action.set_remove_dir(FileRemoveDir {
                            id,
                            path,
                            ..Default::default()
                        });
                        file_action(action)
                    } else {
                        Data::RemoveFile((id, path, 0, is_remote))
                    };
                    (id, command)
                }
                "cancel" => {
                    let Job { job_id } = parse(parameters)?;
                    if job_id <= 0 {
                        return Err(INVALID);
                    }
                    self.send_command(Data::CancelJob(job_id))?;
                    ui.forget_transfer(job_id);
                    return Ok(json!({"ok": true, "job_id": job_id}));
                }
                "confirm_override" => {
                    let Override {
                        job_id,
                        file_num,
                        need_override,
                        remember,
                        is_upload,
                    } = parse(parameters)?;
                    if job_id <= 0 || file_num < 0 {
                        return Err(INVALID);
                    }
                    (
                        job_id,
                        Data::SetConfirmOverrideFile((
                            job_id,
                            file_num,
                            need_override,
                            remember,
                            is_upload,
                        )),
                    )
                }
                _ => return Err(INVALID),
            };
            self.send_command(command)?;
            Ok(json!({"ok": true, "job_id": job}))
        })
    }

    pub(crate) fn terminal_call(&self, op: &str, parameters: &str) -> Command {
        self.command(|| {
            if self.mode != Mode::Terminal || !self.session.ui_handler.connected() {
                return Err(UNAVAILABLE);
            }
            let sent = match op {
                "open" | "resize" => {
                    let TerminalSize {
                        terminal_id,
                        rows,
                        cols,
                    } = parse(parameters)?;
                    if terminal_id < 0 || rows == 0 || cols == 0 {
                        return Err(INVALID);
                    }
                    if op == "open" {
                        self.session
                            .open_terminal(terminal_id, u32::from(rows), u32::from(cols))
                    } else {
                        self.session
                            .resize_terminal(terminal_id, u32::from(rows), u32::from(cols))
                    }
                }
                "input" => {
                    let TerminalInput { terminal_id, data } = parse(parameters)?;
                    if terminal_id < 0 {
                        return Err(INVALID);
                    }
                    self.session.send_terminal_input(terminal_id, data)
                }
                "close" => {
                    let Terminal { terminal_id } = parse(parameters)?;
                    if terminal_id < 0 {
                        return Err(INVALID);
                    }
                    self.session.close_terminal(terminal_id)
                }
                _ => return Err(INVALID),
            };
            sent.then_some(()).ok_or(UNAVAILABLE)
        })
    }

    fn read_directory(&self, path: String, is_remote: bool, include_hidden: bool) -> Command {
        if is_remote {
            let mut action = FileAction::new();
            action.set_read_dir(ReadDir {
                path,
                include_hidden,
                ..ReadDir::default()
            });
            return self.send_command(file_action(action));
        }
        let ui = self.session.ui_handler.clone();
        runtime()?.spawn_blocking(move || {
            let path = if path.is_empty() {
                fs::get_home_as_string()
            } else {
                path
            };
            match fs::read_dir(&fs::get_path(&path), include_hidden) {
                Ok(directory) => {
                    ui.update_folder_files(0, &directory.entries, directory.path, true, false)
                }
                Err(error) => ui.job_error(0, error.to_string(), -1),
            }
        });
        Ok(())
    }

    pub(super) fn send_command(&self, data: Data) -> Command {
        self.sender()?.send(data).map_err(|_| UNAVAILABLE)
    }
}

fn file_action(action: FileAction) -> Data {
    let mut message = Message::new();
    message.set_file_action(action);
    Data::Message(message)
}

fn remote_by_default() -> bool {
    true
}

fn parse<T: DeserializeOwned>(parameters: &str) -> Result<T, i32> {
    if parameters.len() > 64 * 1024 || !parameters.trim_start().starts_with('{') {
        return Err(INVALID);
    }
    serde_json::from_str(parameters).map_err(|_| INVALID)
}

fn check_path(path: &str, is_remote: bool, allow_empty: bool) -> Command {
    if allow_empty && (path.is_empty() || (cfg!(windows) && path == "/")) {
        return Ok(());
    }
    if path.is_empty() || path.contains('\0') || (!is_remote && !Path::new(path).is_absolute()) {
        return Err(INVALID);
    }
    Ok(())
}

fn runtime() -> Result<hbb_common::tokio::runtime::Handle, i32> {
    STATE
        .lock()
        .unwrap()
        .as_ref()
        .map(|bridge| bridge.runtime.handle().clone())
        .ok_or(UNAVAILABLE)
}
