use std::{ffi::CString, sync::Mutex};

use serde_json::{Value, json};

use crate::{config, kfr_rd_session_fs_call, session_ui};

use super::{take_json, wait_event};

pub(super) fn verify_file_commands(observed: &Mutex<Vec<Value>>, directory: &std::path::Path, handle: u64) {
    let source = directory.join("source.txt");
    let uploaded = directory.join("uploaded.txt");
    let downloaded = directory.join("downloaded.txt");
    let folder = directory.join("folder");
    std::fs::write(&source, b"TEST_FILE").unwrap();
    for is_remote in [false, true] {
        assert_eq!(
            fs_call(
                handle,
                "read_dir",
                json!({"path":directory, "is_remote":is_remote})
            )["ok"],
            true
        );
        let listing = wait_event(observed, |event| {
            event["type"] == "fs_dir_list"
                && event["handle"] == handle
                && event["is_local"] == !is_remote
                && event["path"] == directory.to_str().unwrap()
        });
        let entries = listing["entries"].as_array().unwrap();
        let entry = entries
            .iter()
            .find(|entry| entry["name"] == "source.txt")
            .unwrap();
        assert_eq!(entry["path"], source.to_str().unwrap());
        assert_eq!(entry["size"], 9);
        assert_eq!(entry["is_dir"], false);
        assert!(entry["modified"].as_u64().is_some_and(|time| time > 0));
    }
    for (op, params) in [
        ("create_dir", json!({"path":folder})),
        ("upload", json!({"path":source,"to":uploaded})),
        ("download", json!({"path":uploaded,"to":downloaded})),
    ] {
        let response = fs_call(handle, op, params);
        let job = response["job_id"]
            .as_i64()
            .unwrap_or_else(|| panic!("{response}"));
        let finished = wait_event(observed, |event| {
            event["type"] == "fs_job_progress"
                && event["handle"] == handle
                && event["job_id"] == job
                && event["done"] == true
        });
        assert_eq!(finished["error"], "", "{finished}");
    }
    assert!(folder.is_dir());
    assert_eq!(std::fs::read(&uploaded).unwrap(), b"TEST_FILE");
    assert_eq!(std::fs::read(&downloaded).unwrap(), b"TEST_FILE");

    std::fs::write(&downloaded, b"DIFFERENT").unwrap();
    let response = fs_call(handle, "download", json!({"path":uploaded,"to":downloaded}));
    let job_id = response["job_id"].as_i64().unwrap();
    let collision = wait_event(observed, |event| {
        event["type"] == "fs_override_confirm"
            && event["handle"] == handle
            && event["job_id"] == job_id
    });
    assert_eq!(collision["path"], downloaded.to_str().unwrap());
    assert_eq!(collision["is_upload"], false);
    assert_eq!(
        fs_call(
            handle,
            "confirm_override",
            json!({
                "job_id":job_id, "file_num":collision["file_num"], "need_override":false, "is_upload":false,
            })
        )["ok"],
        true
    );
    wait_event(observed, |event| {
        event["type"] == "fs_job_progress"
            && event["handle"] == handle
            && event["job_id"] == job_id
            && event["done"] == true
    });
    assert_eq!(std::fs::read(&downloaded).unwrap(), b"DIFFERENT");

    let canceled = fs_call(handle, "download", json!({"path":uploaded,"to":downloaded}));
    let pending = wait_event(observed, |event| {
        event["type"] == "fs_override_confirm"
            && event["handle"] == handle
            && event["job_id"] == canceled["job_id"]
    });
    assert_eq!(
        fs_call(handle, "cancel", json!({"job_id":pending["job_id"]}))["ok"],
        true
    );
    assert_eq!(
        fs_call(
            handle,
            "confirm_override",
            json!({
                "job_id":pending["job_id"], "file_num":pending["file_num"], "need_override":true, "is_upload":false,
            })
        )["ok"],
        true
    );
    let next_path = directory.join("after-cancel.txt");
    let next = fs_call(handle, "download", json!({"path":uploaded, "to":next_path}));
    let finished = wait_event(observed, |event| {
        event["type"] == "fs_job_progress"
            && event["handle"] == handle
            && event["job_id"] == next["job_id"]
            && event["done"] == true
    });
    assert_eq!(finished["error"], "", "{finished}");
    assert_eq!(std::fs::read(&next_path).unwrap(), b"TEST_FILE");
    assert_eq!(std::fs::read(&downloaded).unwrap(), b"DIFFERENT");
    let remove = fs_call(handle, "remove", json!({"path":uploaded}));
    wait_event(observed, |event| {
        event["type"] == "fs_job_progress"
            && event["handle"] == handle
            && event["job_id"] == remove["job_id"]
            && event["done"] == true
    });
    assert!(!uploaded.exists());

    for is_remote in [false, true] {
        let parent = folder.join(if is_remote { "remote" } else { "local" });
        let child = parent.join("keep");
        std::fs::create_dir_all(&child).unwrap();
        let remove = fs_call(
            handle,
            "remove",
            json!({"path":parent, "is_dir":true, "is_remote":is_remote}),
        );
        let result = wait_event(observed, |event| {
            event["type"] == "fs_job_progress"
                && event["handle"] == handle
                && event["job_id"] == remove["job_id"]
                && event["done"] == true
        });
        assert!(!result["error"].as_str().unwrap().is_empty());
        assert!(child.is_dir());
    }
}

fn fs_call(handle: u64, op: &str, parameters: Value) -> Value {
    let op = CString::new(op).unwrap();
    let parameters = CString::new(parameters.to_string()).unwrap();
    take_json(unsafe { kfr_rd_session_fs_call(handle, op.as_ptr(), parameters.as_ptr()) })
}

#[test]
fn windows_drive_listing_returns_an_absolute_drive_root() {
    use base::message_proto::{FileEntry, FileType, PeerInfo};
    use librustdesk::InvokeUiSession;

    let (events, mut receiver) = config::Events::channel();
    let ui = session_ui::SessionUi::new(37, "123456789".to_owned(), events);
    ui.set_peer_info(&PeerInfo {
        platform: "Windows".into(),
        ..Default::default()
    });
    ui.update_folder_files(
        0,
        &vec![FileEntry {
            name: "C:".into(),
            entry_type: FileType::DirDrive.into(),
            ..Default::default()
        }],
        "/".into(),
        false,
        false,
    );
    let listing = std::iter::from_fn(|| receiver.try_recv().ok())
        .find(|event| event["type"] == "fs_dir_list")
        .unwrap();
    assert_eq!(listing["entries"][0]["path"], "C:\\");
    assert_eq!(listing["entries"][0]["is_dir"], true);
}
