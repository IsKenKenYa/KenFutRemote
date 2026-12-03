use std::net::{Ipv4Addr, SocketAddr};

use super::*;
use crate::modules::lan_direct::BootstrapError;

#[tokio::test]
async fn local_ipc_round_trips_status_passcode_toggle_and_shutdown() {
    let unique = format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    #[cfg(windows)]
    let endpoint = format!(r"\\.\pipe\kfr-daemon-test-{unique}");
    #[cfg(unix)]
    let endpoint = std::env::temp_dir()
        .join(format!("kfr-daemon-test-{unique}.sock"))
        .to_string_lossy()
        .into_owned();

    let verifier = Arc::new(Mutex::new(BootstrapVerifier::new("111111").unwrap()));
    let shutdown = Arc::new(Notify::new());
    let state = Arc::new(DaemonIpcState {
        bind_addr: SocketAddr::from((Ipv4Addr::LOCALHOST, 52888)),
        spki_sha256_hex: "aa".repeat(32),
        platform: "windows".into(),
        cert_path: String::new(),
        key_path: String::new(),
        host: DaemonHost::Bootstrap(Arc::clone(&verifier)),
        authorized_sessions: Arc::new(Mutex::new(VecDeque::new())),
        controls: Arc::new(DaemonHostControls::new()),
        shutdown: Arc::clone(&shutdown),
    });

    let ep_clone = endpoint.clone();
    let st_clone = Arc::clone(&state);
    let server_task = tokio::spawn(async move { serve_local_ipc(ep_clone, st_clone).await });

    // Brief yield so listener creates pipe/socket
    tokio::time::sleep(std::time::Duration::from_millis(40)).await;

    let resp = call_local_ipc(&endpoint, &DaemonIpcRequest::Status).await.unwrap();
    assert!(resp.ok);
    let status = resp.status.unwrap();
    assert!(status.incoming_enabled);
    assert!(!status.unified_host_ready);

    let rot = call_local_ipc(&endpoint, &DaemonIpcRequest::SetPasscode { passcode: "654321".into() }).await.unwrap();
    assert!(rot.ok);
    assert!(verifier.lock().unwrap().verify("654321").is_ok());

    let bad = call_local_ipc(&endpoint, &DaemonIpcRequest::SetPasscode { passcode: "abc".into() }).await.unwrap();
    assert!(!bad.ok);

    let off = call_local_ipc(&endpoint, &DaemonIpcRequest::SetIncomingEnabled { enabled: false }).await.unwrap();
    assert!(off.ok);
    assert!(!off.status.unwrap().incoming_enabled);
    assert_eq!(verifier.lock().unwrap().verify("654321"), Err(BootstrapError::IncomingDisabled));

    let vdisp = call_local_ipc(&endpoint, &DaemonIpcRequest::VirtualDisplayCapability)
        .await
        .unwrap();
    assert!(vdisp.ok);
    assert!(vdisp.payload.is_some());

    let bye = call_local_ipc(&endpoint, &DaemonIpcRequest::Shutdown).await.unwrap();
    assert!(bye.ok);
    server_task.await.unwrap().unwrap();
}
