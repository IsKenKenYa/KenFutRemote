//! End-to-end tests for unified `:52888` Sidecar & PortForward channels.

use std::ffi::{CStr, CString};
use std::io::{Read, Write};
use std::net::TcpListener as StdTcpListener;

use kfr_protocol::auth::DevicePlatform;
use kfr_protocol::extensions::media::SessionPermissions;
use kfr_protocol::extensions::sidecar::{
    FileOfferDescriptor, FileOfferList, FilePullRequest, PortForwardRule,
};

use super::*;
use crate::store::KfrStateStore;
use crate::c_api::kfr_core_string_free;
use crate::unified::client::direct_connect;
use crate::unified::host::KfrCoreHostHandle;
use crate::unified::sidecar_ffi::kfr_core_sidecar_clipboard_stage;

#[test]
fn unified_port_sidecar_serves_files_clipboard_pty_and_port_forward() {
    let root = std::env::temp_dir().join(format!(
        "kfr-sidecar-e2e-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let host_store = Arc::new(KfrStateStore::open(Some(&root.join("host"))).unwrap());
    let client_store = KfrStateStore::open(Some(&root.join("client"))).unwrap();
    let host = KfrCoreHostHandle::start_without_capture(
        host_store,
        "127.0.0.1:0".parse().unwrap(),
        "sidecar-host".into(),
        DevicePlatform::Macos,
        "123456",
        true,
    )
    .unwrap();
    host.set_permissions(SessionPermissions::ALL);
    let addr = host.local_addr().to_string();

    // 1) Authenticate on :52888 kfr-lan-direct-v1
    let conn = direct_connect(
        &client_store,
        &addr,
        Some("123456"),
        false,
        "sidecar-client",
        DevicePlatform::Macos,
        3_000,
    );
    assert!(conn.accepted, "direct_connect failed: {conn:?}");
    let sid = conn.session_id.expect("session_id");
    let spki = conn.spki_sha256_hex;

    // 2) File roots, list dir, upload and download over Sidecar
    let roots = sidecar_list_roots(&addr, &spki, &sid).unwrap();
    assert!(!roots.is_empty());

    let work_dir = root.join("fs-work");
    std::fs::create_dir_all(&work_dir).unwrap();
    let local_src = work_dir.join("upload.txt");
    let remote_dst = work_dir.join("uploaded.txt");
    let local_dl = work_dir.join("downloaded.txt");
    let contents: Vec<_> = (0..MAX_READ_CHUNK_BYTES + 17).map(|i| i as u8).collect();
    std::fs::write(&local_src, &contents).unwrap();

    let up_bytes =
        sidecar_upload_file(&addr, &spki, &sid, &local_src, remote_dst.to_str().unwrap()).unwrap();
    assert_eq!(up_bytes, contents.len() as u64);
    let entries = sidecar_list_dir(&addr, &spki, &sid, work_dir.to_str().unwrap(), false).unwrap();
    assert!(entries.iter().any(|e| e.name == "uploaded.txt"));
    let dl_bytes =
        sidecar_download_file(&addr, &spki, &sid, remote_dst.to_str().unwrap(), &local_dl).unwrap();
    assert_eq!(dl_bytes, contents.len() as u64);
    assert_eq!(std::fs::read(&local_dl).unwrap(), contents);

    // 3) Clipboard stage and materialize over Sidecar
    let rt = sidecar_runtime().unwrap();
    rt.block_on(async {
        let (_ep, conn) = dial_alpn(&addr, &spki, SIDECAR_ALPN).await.unwrap();
        let payload = [0, 10, 255];
        let (mut send, recv) = conn.open_bi().await.unwrap();
        write_json_line(&mut send, &SidecarRequest::FsReadChunk {
            session_id: sid.clone(),
            path: remote_dst.to_str().unwrap().to_owned(),
            offset: 255,
            length: 3,
        }).await.unwrap();
        send.finish().unwrap();
        let mut reader = BufReader::new(recv);
        let header: SidecarResponse = read_json_line(&mut reader, 256).await.unwrap();
        assert!(matches!(header, SidecarResponse::FileChunk { offset: 255, byte_len: 3, .. }));
        let mut raw = Vec::new();
        reader.read_to_end(&mut raw).await.unwrap();
        assert_eq!(raw, [255, 0, 1]);

        for byte_len in [2, 4, MAX_READ_CHUNK_BYTES + 1] {
            let response = send_sidecar_request_with_payload(conn.open_bi().await.unwrap(), &SidecarRequest::FsWriteChunk {
                session_id: sid.clone(),
                path: remote_dst.to_str().unwrap().to_owned(),
                offset: 0,
                byte_len,
                truncate: true,
            }, &payload).await.unwrap();
            assert!(matches!(response, SidecarResponse::Error { code, .. } if code == "invalid_payload"));
        }
        assert_eq!(std::fs::read(&remote_dst).unwrap(), contents);
    });
    let offer = FileOfferList {
        session_token: sid.clone(),
        revision: 1,
        files: vec![FileOfferDescriptor {
            file_id: 7,
            relative_path: "clip.txt".into(),
            size_bytes: 9,
            mime: Some("text/plain".into()),
        }],
    };
    let staged = rt
        .block_on(sidecar_round_trip(
            &addr,
            &spki,
            &SidecarRequest::ClipboardStage {
                session_id: sid.clone(),
                offer,
            },
        ))
        .unwrap();
    assert!(matches!(
        staged,
        SidecarResponse::ClipboardStaged { revision: 1, .. }
    ));

    let clip_out = root.join("clip-dest");
    std::fs::create_dir_all(&clip_out).unwrap();
    let materialized = rt
        .block_on(async {
            let (_ep, conn) = dial_alpn(&addr, &spki, SIDECAR_ALPN).await?;
            send_sidecar_request_with_payload(conn.open_bi().await?, &SidecarRequest::ClipboardMaterialize {
                session_id: sid.clone(),
                pull: FilePullRequest {
                    session_token: sid.clone(),
                    revision: 1,
                    file_id: 7,
                    attempt_id: 1,
                },
                byte_len: 9,
                target_dir: clip_out.to_str().unwrap().to_owned(),
            },
            b"clip-data").await
        })
        .unwrap();
    let SidecarResponse::ClipboardMaterialized { final_path } = materialized else {
        panic!("expected ClipboardMaterialized, got {materialized:?}");
    };
    assert_eq!(std::fs::read(&final_path).unwrap(), b"clip-data");
    assert!(!clip_out.join("clip.txt").exists());

    // 4) Remote PTY over Sidecar
    let pty = RemotePtyClient::open(&addr, &spki, &sid, 100, 30).unwrap();
    pty.write(b"echo KFR_REMOTE_PTY_OK\r\nexit\r\n").unwrap();
    let mut collected = String::new();
    for _ in 0..40 {
        let (chunk, exited, _) = pty.poll_output(100);
        collected.push_str(&String::from_utf8_lossy(&chunk));
        if collected.contains("KFR_REMOTE_PTY_OK") || exited {
            break;
        }
    }
    assert!(
        collected.contains("KFR_REMOTE_PTY_OK"),
        "unexpected remote PTY output: {collected:?}"
    );
    pty.close();

    // 5) Port forward via kfr-portfwd-v1 on same :52888 port
    let echo_listener = StdTcpListener::bind("127.0.0.1:0").unwrap();
    let echo_port = echo_listener.local_addr().unwrap().port();
    let echo_thread = std::thread::spawn(move || {
        if let Ok((mut s, _)) = echo_listener.accept() {
            let mut buf = [0u8; 32];
            if let Ok(n) = s.read(&mut buf) {
                let _ = s.write_all(&buf[..n]);
            }
        }
    });
    let probe_local = StdTcpListener::bind("127.0.0.1:0").unwrap();
    let local_fwd_addr = probe_local.local_addr().unwrap().to_string();
    drop(probe_local);

    let fwd = RemotePortForwardClient::start(
        &addr,
        &spki,
        &sid,
        PortForwardRule {
            id: "echo-test".into(),
            local_bind: local_fwd_addr.clone(),
            remote_host: "127.0.0.1".into(),
            remote_port: echo_port,
        },
    )
    .unwrap();
    let mut client_tcp = std::net::TcpStream::connect(&local_fwd_addr).unwrap();
    client_tcp.write_all(b"ping-kfr").unwrap();
    let mut reply = [0u8; 8];
    client_tcp.read_exact(&mut reply).unwrap();
    assert_eq!(&reply, b"ping-kfr");
    drop(client_tcp);
    fwd.stop();
    let _ = echo_thread.join();

    // 6) Permission enforcement: revoking FILE_TRANSFER denies FsListRoots
    host.set_permissions(SessionPermissions::VIEW);
    let denied = sidecar_list_roots(&addr, &spki, &sid);
    assert!(
        denied.is_err(),
        "expected permission_denied after revoking FILE_TRANSFER"
    );

    host.stop();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn sidecar_clipboard_stage_c_abi_pushes_real_bytes_and_returns_host_paths() {
    let root = std::env::temp_dir().join(format!(
        "kfr-sidecar-clip-cabi-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let host_store = Arc::new(KfrStateStore::open(Some(&root.join("host"))).unwrap());
    let client_store = KfrStateStore::open(Some(&root.join("client"))).unwrap();
    let host = KfrCoreHostHandle::start_without_capture(
        host_store,
        "127.0.0.1:0".parse().unwrap(),
        "clip-host".into(),
        DevicePlatform::Macos,
        "654321",
        true,
    )
    .unwrap();
    // 仅授予 CLIPBOARD 权限也必须允许暂存与读取剪贴板文件。
    host.set_permissions(SessionPermissions::VIEW.union(SessionPermissions::CLIPBOARD));
    let addr = host.local_addr().to_string();

    let conn = direct_connect(
        &client_store,
        &addr,
        Some("654321"),
        false,
        "clip-client",
        DevicePlatform::Macos,
        3_000,
    );
    assert!(conn.accepted, "direct_connect failed: {conn:?}");
    let sid = conn.session_id.expect("session_id");
    let spki = conn.spki_sha256_hex;

    let src_dir = root.join("controller-src");
    std::fs::create_dir_all(&src_dir).unwrap();
    let src_file = src_dir.join("notes.txt");
    std::fs::write(&src_file, b"real-controller-file-bytes-12345").unwrap();

    let c_ep = CString::new(addr.as_str()).unwrap();
    let c_spki = CString::new(spki.as_str()).unwrap();
    let c_sid = CString::new(sid.as_str()).unwrap();
    let paths_json = serde_json::to_string(&vec![src_file.to_string_lossy().into_owned()]).unwrap();
    let c_paths = CString::new(paths_json).unwrap();

    let raw_ptr = unsafe {
        kfr_core_sidecar_clipboard_stage(
            c_ep.as_ptr(),
            c_spki.as_ptr(),
            c_sid.as_ptr(),
            c_paths.as_ptr(),
        )
    };
    assert!(!raw_ptr.is_null());
    let json_str = unsafe { CStr::from_ptr(raw_ptr) }.to_string_lossy().into_owned();
    unsafe { kfr_core_string_free(raw_ptr) };

    let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
    assert_eq!(parsed["ok"], true, "unexpected C ABI reply: {json_str}");
    let files = parsed["files"].as_array().expect("files array");
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["name"], "notes.txt");
    assert_eq!(files[0]["size"], 32);
    let host_staged_path = files[0]["remote_path"].as_str().expect("remote_path");
    assert_ne!(host_staged_path, src_file.to_string_lossy());
    assert_eq!(
        std::fs::read(host_staged_path).unwrap(),
        b"real-controller-file-bytes-12345"
    );

    // 验证仅持有 CLIPBOARD 权限的会话可读取本会话暂存文件，但不得读取宿主任意其他路径。
    let dl_dest = root.join("clip-verify-dl.txt");
    let dl_bytes = sidecar_download_file(&addr, &spki, &sid, host_staged_path, &dl_dest).unwrap();
    assert_eq!(dl_bytes, 32);
    assert_eq!(
        std::fs::read(&dl_dest).unwrap(),
        b"real-controller-file-bytes-12345"
    );
    let denied_arbitrary =
        sidecar_download_file(&addr, &spki, &sid, src_file.to_str().unwrap(), &root.join("should-fail.txt"));
    assert!(
        denied_arbitrary.is_err(),
        "clipboard-only session must not read arbitrary host files"
    );

    // 验证正向文件剪贴板白名单：被控端通过 send_control_json 发出 clipboard_file_offer 后，
    // 仅持有 CLIPBOARD 权限的会话也可读取该已发布文件。
    let offered_file = src_dir.join("host-offered.txt");
    std::fs::write(&offered_file, b"host-offered-clipboard-bytes").unwrap();
    let offer_json = serde_json::json!({
        "type": "clipboard_file_offer",
        "offer_id": "host-offer-1",
        "entries": [{
            "name": "host-offered.txt",
            "size": 28,
            "remote_path": offered_file.to_string_lossy()
        }]
    })
    .to_string();
    let _ = host.send_control_json(&offer_json);
    let offered_dl = root.join("host-offered-dl.txt");
    let offered_bytes =
        sidecar_download_file(&addr, &spki, &sid, offered_file.to_str().unwrap(), &offered_dl)
            .unwrap();
    assert_eq!(offered_bytes, 28);
    assert_eq!(
        std::fs::read(&offered_dl).unwrap(),
        b"host-offered-clipboard-bytes"
    );

    host.stop();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn sidecar_rejects_unauthenticated_session_id() {
    let root = std::env::temp_dir().join(format!(
        "kfr-sidecar-unauth-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let host_store = Arc::new(KfrStateStore::open(Some(&root)).unwrap());
    let spki = host_store.info().spki_sha256_hex;
    let host = KfrCoreHostHandle::start_without_capture(
        host_store,
        "127.0.0.1:0".parse().unwrap(),
        "unauth-host".into(),
        DevicePlatform::Macos,
        "123456",
        true,
    )
    .unwrap();
    let addr = host.local_addr().to_string();

    let err = sidecar_list_roots(&addr, &spki, "forged-session-id").unwrap_err();
    assert!(
        err.to_string().contains("unauthorized"),
        "unexpected err: {err}"
    );

    host.stop();
    let _ = std::fs::remove_dir_all(&root);
}
