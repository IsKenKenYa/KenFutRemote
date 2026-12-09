use std::{ptr::null_mut, sync::Arc, time::Duration};

use kfr_protocol::{
    auth::DevicePlatform,
    extensions::media::{
        HostMediaCapabilities, MEDIA_ALPN, MediaAccept, MediaHello, MediaRejectReason,
        SessionPermissions,
    },
    stream::VideoCodec,
};
use quinn::{Connection, Endpoint, crypto::rustls::QuicClientConfig};
use tokio::time::timeout;

use crate::store::KfrStateStore;
use crate::unified::{client::direct_connect, host::KfrCoreHostHandle};

use super::{
    PinnedSpkiVerifier, SendCtx,
    arbitration::{ClaimDecision, MediaArbitrator},
    media_runtime, parse_spki_hex,
};

fn connect_endpoint(addr: std::net::SocketAddr, pin: &str, alpn: &[u8]) -> Endpoint {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = Arc::new(PinnedSpkiVerifier {
        expected_name: addr.ip().into(),
        expected_pin: parse_spki_hex(pin).unwrap(),
        provider: provider.clone(),
    });
    let mut tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    tls.alpn_protocols = vec![alpn.to_vec()];
    let mut endpoint = Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
    endpoint.set_default_client_config(quinn::ClientConfig::new(Arc::new(
        QuicClientConfig::try_from(tls).unwrap(),
    )));
    endpoint
}

async fn hello(conn: &Connection, sid: &str) -> MediaAccept {
    exchange_hello(conn, &media_hello(sid)).await
}

fn media_hello(sid: &str) -> MediaHello {
    MediaHello {
        session_id: sid.into(),
        supported_codecs: vec![VideoCodec::H264],
        allow_chroma_444: false,
        allow_hdr10: false,
        preferred_width: 1280,
        preferred_height: 720,
        preferred_fps: 60,
        static_fps: 5,
        bitrate_kbps: 8_000,
        audio_opus_48k_stereo: false,
        e2ee_x25519_pub_hex: None,
        e2ee_mlkem768_ek_hex: None,
        e2ee_mlkem768_sig_hex: None,
        identity_pub_hex: None,
        identity_sig_hex: None,
    }
}

async fn exchange_hello(conn: &Connection, hello: &MediaHello) -> MediaAccept {
    let (mut send, mut recv) = conn.open_bi().await.unwrap();
    send.write_all(&serde_json::to_vec(hello).unwrap())
        .await
        .unwrap();
    send.finish().unwrap();
    let raw = timeout(Duration::from_secs(3), recv.read_to_end(16_384))
        .await
        .unwrap()
        .unwrap();
    serde_json::from_slice(&raw).unwrap()
}

#[test]
fn media_different_owner_is_busy_and_same_owner_takes_over() {
    let (host_dir, host_store) = super::super::tests::tmp_store("arbitration-host");
    let (a_dir, a) = super::super::tests::tmp_store("arbitration-a");
    let (b_dir, b) = super::super::tests::tmp_store("arbitration-b");
    let mut prefs = host_store.snapshot().unwrap().preferences;
    prefs.allow_remote_assist = true;
    prefs.allow_unattended_paired = true;
    host_store.update_preferences(prefs).unwrap();
    let host = KfrCoreHostHandle::start(
        host_store.clone(),
        "127.0.0.1:0".parse().unwrap(),
        "Host".into(),
        DevicePlatform::Macos,
        "123456",
        1280,
        720,
        60,
        HostMediaCapabilities::from_mask(1, 60, 5),
        SessionPermissions::ALL,
        None,
        None,
        SendCtx(null_mut()),
    )
    .unwrap();
    let addr = host.local_addr();
    let bootstrap = |store: &KfrStateStore, passcode| {
        let r = direct_connect(
            store,
            &addr.to_string(),
            passcode,
            true,
            "Client",
            DevicePlatform::Windows,
            4000,
        );
        assert!(r.accepted, "{:?}", r.reason);
        r.session_id.unwrap()
    };
    let first = bootstrap(&a, Some("123456"));
    let other = bootstrap(&b, Some("123456"));
    let invalid_codec = bootstrap(&a, None);
    let denied_view = bootstrap(&a, None);
    let invalid_signature = bootstrap(&a, None);
    let next = bootstrap(&a, None);
    media_runtime().unwrap().block_on(async {
        let ep = connect_endpoint(addr, &host_store.info().spki_sha256_hex, MEDIA_ALPN);
        let unauthorized = ep.connect(addr, "127.0.0.1").unwrap().await.unwrap();
        assert_eq!(
            hello(&unauthorized, "invalid-session")
                .await
                .reason
                .as_deref(),
            Some("unauthorized_session")
        );
        let ca = ep.connect(addr, "127.0.0.1").unwrap().await.unwrap();
        assert!(hello(&ca, &first).await.accepted);
        let cb = ep.connect(addr, "127.0.0.1").unwrap().await.unwrap();
        assert_eq!(
            hello(&cb, &other).await.reason.as_deref(),
            Some("host_busy")
        );
        assert!(ca.close_reason().is_none());
        assert_eq!(host.send_frame(1, 1000, 1, 1, 1280, 720, &[1, 2, 3]), 0);
        let mut uni = timeout(Duration::from_secs(2), ca.accept_uni())
            .await
            .unwrap()
            .unwrap();
        assert!(!uni.read_to_end(1024).await.unwrap().is_empty());
        let rejected_codec = ep.connect(addr, "127.0.0.1").unwrap().await.unwrap();
        let unsupported = MediaHello { supported_codecs: vec![VideoCodec::Av1], ..media_hello(&invalid_codec) };
        assert_eq!(exchange_hello(&rejected_codec, &unsupported).await.reason.as_deref(), Some("no_common_codec"));
        assert!(ca.close_reason().is_none());
        assert_eq!(host.send_frame(3, 3000, 1, 1, 1280, 720, &[1, 2, 3]), 0);
        assert!(!timeout(Duration::from_secs(2), ca.accept_uni()).await.unwrap().unwrap().read_to_end(1024).await.unwrap().is_empty());
        host.set_permissions(SessionPermissions::NONE);
        let rejected_view = ep.connect(addr, "127.0.0.1").unwrap().await.unwrap();
        assert_eq!(hello(&rejected_view, &denied_view).await.reason.as_deref(), Some("view_permission_denied"));
        host.set_permissions(SessionPermissions::ALL);
        assert!(ca.close_reason().is_none());
        assert_eq!(host.send_frame(4, 4000, 1, 1, 1280, 720, &[1, 2, 3]), 0);
        assert!(!timeout(Duration::from_secs(2), ca.accept_uni()).await.unwrap().unwrap().read_to_end(1024).await.unwrap().is_empty());
        let rejected_identity = ep.connect(addr, "127.0.0.1").unwrap().await.unwrap();
        let invalid = MediaHello {
            identity_pub_hex: Some(a.info().ed25519_pub_hex),
            identity_sig_hex: Some("invalid".into()),
            e2ee_x25519_pub_hex: Some(crate::e2ee::E2eeKeyExchange::generate().unwrap().public_key_hex()),
            ..media_hello(&invalid_signature)
        };
        assert_eq!(exchange_hello(&rejected_identity, &invalid).await.reason.as_deref(), Some("identity_mismatch"));
        assert!(ca.close_reason().is_none());
        assert_eq!(host.send_frame(5, 5000, 1, 1, 1280, 720, &[1, 2, 3]), 0);
        assert!(!timeout(Duration::from_secs(2), ca.accept_uni()).await.unwrap().unwrap().read_to_end(1024).await.unwrap().is_empty());
        let cc = ep.connect(addr, "127.0.0.1").unwrap().await.unwrap();
        assert!(hello(&cc, &next).await.accepted);
        let closed = timeout(Duration::from_secs(2), ca.closed()).await.unwrap();
        assert!(
            matches!(closed, quinn::ConnectionError::ApplicationClosed(ref close)
            if close.error_code == 4u8.into() && close.reason.as_ref() == b"preempted_by_owner"),
            "{closed:?}"
        );
        assert_eq!(host.send_frame(2, 2000, 1, 1, 1280, 720, &[4, 5, 6]), 0);
        let mut uni = timeout(Duration::from_secs(2), cc.accept_uni())
            .await
            .unwrap()
            .unwrap();
        assert!(!uni.read_to_end(1024).await.unwrap().is_empty());
        cc.close(0u8.into(), b"test completed");
        ep.wait_idle().await;
    });
    host.stop();
    for dir in [host_dir, a_dir, b_dir] {
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn media_handshake_queue_full_returns_structured_rejection() {
    let (host_dir, host_store) = super::super::tests::tmp_store("queue-host");
    let (client_dir, client_store) = super::super::tests::tmp_store("queue-client");
    let mut prefs = host_store.snapshot().unwrap().preferences;
    prefs.allow_remote_assist = true;
    host_store.update_preferences(prefs).unwrap();
    let host = KfrCoreHostHandle::start(
        host_store.clone(),
        "127.0.0.1:0".parse().unwrap(),
        "Host".into(),
        DevicePlatform::Macos,
        "123456",
        1280,
        720,
        60,
        HostMediaCapabilities::from_mask(1, 60, 5),
        SessionPermissions::ALL,
        None,
        None,
        SendCtx(null_mut()),
    )
    .unwrap();
    let addr = host.local_addr();
    let auth = direct_connect(
        &client_store,
        &addr.to_string(),
        Some("123456"),
        false,
        "Client",
        DevicePlatform::Windows,
        4000,
    );
    assert!(auth.accepted);
    let sid = auth.session_id.unwrap();
    media_runtime().unwrap().block_on(async {
        let ep = connect_endpoint(addr, &host_store.info().spki_sha256_hex, MEDIA_ALPN);
        let mut pending = Vec::new();
        for _ in 0..4 {
            let conn = ep.connect(addr, "127.0.0.1").unwrap().await.unwrap();
            let (mut send, recv) = conn.open_bi().await.unwrap();
            send.write_all(b"{").await.unwrap();
            pending.push((conn, send, recv));
        }
        // 给宿主的四个并发握手任务时间接收未完成的 hello。
        tokio::time::sleep(Duration::from_millis(200)).await;
        let overflow = ep.connect(addr, "127.0.0.1").unwrap().await.unwrap();
        let rejected = hello(&overflow, &sid).await;
        assert!(!rejected.accepted);
        assert_eq!(rejected.reason.as_deref(), Some("queue_full"));
        for (conn, _, _) in pending {
            conn.close(0u8.into(), b"test completed");
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        // 超限拒绝不能消耗尚未验证的单次授权。
        let retry = ep.connect(addr, "127.0.0.1").unwrap().await.unwrap();
        assert!(hello(&retry, &sid).await.accepted);
        retry.close(0u8.into(), b"test completed");
        ep.wait_idle().await;
    });
    host.stop();
    for dir in [host_dir, client_dir] {
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn auth_connection_limit_returns_queue_full_to_bootstrap_client() {
    let (host_dir, host_store) = super::super::tests::tmp_store("auth-queue-host");
    let (client_dir, client_store) = super::super::tests::tmp_store("auth-queue-client");
    let mut prefs = host_store.snapshot().unwrap().preferences;
    prefs.allow_remote_assist = true;
    host_store.update_preferences(prefs).unwrap();
    let host = KfrCoreHostHandle::start(
        host_store.clone(),
        "127.0.0.1:0".parse().unwrap(),
        "Host".into(),
        DevicePlatform::Macos,
        "123456",
        1280,
        720,
        60,
        HostMediaCapabilities::from_mask(1, 60, 5),
        SessionPermissions::ALL,
        None,
        None,
        SendCtx(null_mut()),
    )
    .unwrap();
    let addr = host.local_addr();
    let rt = media_runtime().unwrap();
    let (ep, pending) = rt.block_on(async {
        let ep = connect_endpoint(
            addr,
            &host_store.info().spki_sha256_hex,
            super::super::host::LAN_DIRECT_ALPN,
        );
        let mut pending = Vec::new();
        for _ in 0..32 {
            let conn = ep.connect(addr, "127.0.0.1").unwrap().await.unwrap();
            let (mut send, recv) = conn.open_bi().await.unwrap();
            send.write_all(b"{").await.unwrap();
            pending.push((conn, send, recv));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        (ep, pending)
    });
    let result = direct_connect(
        &client_store,
        &addr.to_string(),
        Some("123456"),
        false,
        "Client",
        DevicePlatform::Windows,
        4000,
    );
    assert!(result.ok && !result.accepted);
    assert_eq!(result.reason.as_deref(), Some("queue_full"));
    rt.block_on(async {
        for (conn, _, _) in pending {
            conn.close(0u8.into(), b"test completed");
        }
        ep.wait_idle().await;
    });
    host.stop();
    for dir in [host_dir, client_dir] {
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn media_reject_reason_preserves_wire_reason_string() {
    let caps = HostMediaCapabilities::from_mask(1, 60, 5);
    for (reason, wire) in [
        (
            MediaRejectReason::UnauthorizedSession,
            "unauthorized_session",
        ),
        (MediaRejectReason::InvalidAuth, "invalid_auth"),
        (MediaRejectReason::IdentityMismatch, "identity_mismatch"),
        (MediaRejectReason::NoCommonCodec, "no_common_codec"),
        (
            MediaRejectReason::ViewPermissionDenied,
            "view_permission_denied",
        ),
        (MediaRejectReason::HostBusy, "host_busy"),
        (MediaRejectReason::PreemptedByOwner, "preempted_by_owner"),
        (MediaRejectReason::QueueFull, "queue_full"),
    ] {
        assert_eq!(serde_json::to_value(reason).unwrap(), wire);
        let rejected = MediaAccept::reject(reason, &caps, 1280, 720);
        let decoded: MediaAccept =
            serde_json::from_slice(&serde_json::to_vec(&rejected).unwrap()).unwrap();
        assert!(!decoded.accepted);
        assert_eq!(decoded.reason.as_deref(), Some(wire));
        assert_eq!(decoded.permissions, SessionPermissions::NONE);
    }
}

#[test]
fn arbitration_ignores_stale_release_and_unknown_owner() {
    let arb = MediaArbitrator::default();
    for id in ["unknown", ""] {
        assert!(matches!(
            arb.try_claim(id, "first", true),
            ClaimDecision::Accepted
        ));
        assert!(matches!(
            arb.try_claim(id, "second", true),
            ClaimDecision::Reject(MediaRejectReason::HostBusy)
        ));
        arb.release("first");
    }
    assert!(matches!(
        arb.try_claim("a", "new", true),
        ClaimDecision::Accepted
    ));
    arb.release("first");
    assert!(matches!(
        arb.try_claim("b", "other", true),
        ClaimDecision::Reject(MediaRejectReason::HostBusy)
    ));
    arb.release("new");
    assert!(matches!(
        arb.try_claim("b", "other", true),
        ClaimDecision::Accepted
    ));
}

#[tokio::test]
async fn arbitration_takeover_timeout_does_not_replace_unreleased_session() {
    let arb = MediaArbitrator::default();
    let old = arb.claim("a", "old").await.unwrap();
    assert!(matches!(
        arb.claim("a", "new").await,
        Err(MediaRejectReason::HostBusy)
    ));
    assert!(matches!(
        arb.claim("b", "other").await,
        Err(MediaRejectReason::HostBusy)
    ));
    drop(old);
    assert!(arb.claim("a", "retry").await.is_ok());
}
