use std::collections::VecDeque;
use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, ensure};
use kfr_core::{
    store::{KfrStateStore, default_data_root},
    unified::host::KfrCoreHostHandle,
};
use kfr_daemon::modules::local_ipc::{
    DaemonHost, DaemonHostControls, DaemonIpcState, default_ipc_endpoint, serve_local_ipc,
};
use tokio::sync::Notify;

use super::{Args, LAN_DIRECT_PORT, device_name, read_passcode};

pub async fn serve(args: Args, bind: SocketAddr) -> Result<()> {
    ensure!(bind == SocketAddr::from((Ipv4Addr::UNSPECIFIED, LAN_DIRECT_PORT)), "service mode requires 0.0.0.0:52888");
    let no_ipc = args.no_ipc;
    let ipc_endpoint = args.ipc_endpoint.clone().unwrap_or_else(default_ipc_endpoint);
    let state = tokio::task::spawn_blocking(move || start(&args, bind)).await??;
    let port_conflict = state.snapshot().port_owned_by_desktop;
    let shutdown = state.shutdown.clone();
    // 监听安全桌面（锁屏/UAC）切换，自动触发隐私屏恢复，防止锁屏后本地黑屏锁死。
    let watch_state = state.clone();
    let watch_shutdown = shutdown.clone();
    let desktop_watchdog = tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(2));
        loop {
            tokio::select! {
                _ = watch_shutdown.notified() => break,
                _ = interval.tick() => {
                    if let Ok(snap) = kfr_daemon::modules::win_session::query_input_desktop()
                        && snap.secure_desktop
                    {
                        let _ = watch_state.controls.on_desktop_locked();
                    }
                }
            }
        }
    });
    let result = if no_ipc {
        tokio::signal::ctrl_c().await.map_err(Into::into)
    } else {
        let ipc = serve_local_ipc(ipc_endpoint, state.clone());
        tokio::pin!(ipc);
        tokio::select! {
            result = &mut ipc => result,
            signal = tokio::signal::ctrl_c() => {
                shutdown.notify_waiters();
                match signal {
                    Ok(()) => ipc.await,
                    Err(err) => Err(err.into()),
                }
            }
        }
    };
    shutdown.notify_waiters();
    let _ = desktop_watchdog.await;
    tokio::task::spawn_blocking(move || -> Result<()> {
        let _ = state.controls.on_session_disconnect();
        state.controls.recover_all_on_shutdown();
        if let DaemonHost::Unified(host) = &state.host
            && let Some(host) = host.lock().map_err(|_| anyhow::anyhow!("host lock poisoned"))?.take()
        {
            host.stop();
        }
        Ok(())
    }).await??;
    result?;
    ensure!(!port_conflict, "port_owned_by_desktop: unified host did not start");
    Ok(())
}

fn start(args: &Args, bind: SocketAddr) -> Result<Arc<DaemonIpcState>> {
    let platform = args.platform.device_platform()?;
    let passcode = read_passcode(args)?;
    let root = match &args.lan_direct_identity_dir {
        Some(dir) => {
            ensure!(dir.file_name().is_some_and(|name| name == "identity"), "service identity directory must be <data-root>/identity");
            dir.parent().filter(|parent| !parent.as_os_str().is_empty()).context("missing service data root")?.to_path_buf()
        }
        None => default_data_root(),
    };
    let store = Arc::new(KfrStateStore::open(Some(&root))?);
    let info = store.info();
    let mode = match KfrCoreHostHandle::start_without_capture(store, bind, device_name(platform), platform, &passcode, !args.lan_direct_start_disabled) {
        Ok(host) => {
            tracing::warn!(%bind, unified_host_ready = true, no_capture_source = true, "unified authentication and media ALPN listening; capture/encoding unavailable");
            DaemonHost::Unified(Box::new(Mutex::new(Some(host))))
        }
        Err(err) if err.chain().any(|cause| cause.downcast_ref::<std::io::Error>().is_some_and(|io| io.kind() == ErrorKind::AddrInUse)) => {
            tracing::error!(%bind, port_owned_by_desktop = true, "unified port occupied; service IPC only (no second listener)");
            DaemonHost::PortOwnedByDesktop
        }
        Err(err) => return Err(err),
    };
    Ok(Arc::new(DaemonIpcState {
        bind_addr: bind,
        spki_sha256_hex: info.spki_sha256_hex,
        platform: platform.as_str().to_owned(),
        cert_path: info.cert_path,
        key_path: info.key_path,
        host: mode,
        authorized_sessions: Arc::new(Mutex::new(VecDeque::new())),
        controls: Arc::new(DaemonHostControls::new()),
        shutdown: Arc::new(Notify::new()),
    }))
}

#[cfg(test)]
mod tests {
    use std::{fs, time::{SystemTime, UNIX_EPOCH}};

    use clap::Parser;
    use kfr_core::{store::decode_hex_fixed, unified::client::{direct_connect, probe_unified_host}};
    use kfr_protocol::auth::DevicePlatform;
    use kfr_daemon::modules::local_ipc::DaemonIpcRequest;

    use super::*;

    #[test]
    fn service_reports_no_capture_and_does_not_duplicate_occupied_port() {
        let root = std::env::temp_dir().join(format!("kfr-service-test-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        let identity = root.join("identity");
        let args = Args::try_parse_from([
            "kfrd", "--service-mode", "--platform", "windows", "--lan-direct-bind", "0.0.0.0:52888", "--lan-direct-passcode", "123456", "--lan-direct-identity-dir", identity.to_str().unwrap(), "--skip-host-check",
        ]).unwrap();
        let state = start(&args, "127.0.0.1:0".parse().unwrap()).unwrap();
        let DaemonHost::Unified(host) = &state.host else { panic!("host not started") };
        let addr = host.lock().unwrap().as_ref().unwrap().local_addr();
        let ready = state.snapshot();
        assert!(ready.unified_host_ready && ready.no_capture_source && ready.incoming_enabled);
        let probe = probe_unified_host(addr, decode_hex_fixed(&ready.spki_sha256_hex).unwrap(), 3_000);
        assert!(probe.auth.online && probe.media.online);
        let client = KfrStateStore::open(Some(&root.join("client"))).unwrap();
        let connect = || direct_connect(&client, &addr.to_string(), Some("123456"), false, "example.test", DevicePlatform::Macos, 3_000);
        assert!(connect().accepted);
        let conflict = start(&args, addr).unwrap();
        let blocked = conflict.snapshot();
        assert!(blocked.port_owned_by_desktop && !blocked.unified_host_ready);
        assert!(!conflict.handle(DaemonIpcRequest::SetIncomingEnabled { enabled: true }).ok);
        assert!(matches!(conflict.host, DaemonHost::PortOwnedByDesktop));
        assert!(state.handle(DaemonIpcRequest::SetIncomingEnabled { enabled: false }).ok);
        assert!(!state.snapshot().incoming_enabled);
        assert_eq!(connect().reason.as_deref(), Some("incoming_disabled"));
        host.lock().unwrap().take().unwrap().stop();
        fs::remove_dir_all(root).unwrap();
    }
}
