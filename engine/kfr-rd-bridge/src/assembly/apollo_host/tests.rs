use super::*;
use hbb_common::tokio;

#[cfg(unix)]
mod pairing;

#[tokio::test]
async fn apollo_cookie_login_submits_pin_over_https() {
    use axum::{Json, Router, http::{HeaderMap, StatusCode}, routing::post};
    use tokio::{net::TcpListener, task::JoinSet};

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let admin = Router::new()
        .route("/api/login", post(|Json(body): Json<serde_json::Value>| async move {
            assert_eq!(body, json!({"username":"kfr-test", "password":"TEST_PASSWORD"}));
            [("set-cookie", "auth=TEST_TOKEN; Secure; SameSite=Strict; Path=/")]
        }))
        .route("/api/pin", post(|headers: HeaderMap, Json(body): Json<serde_json::Value>| async move {
            if headers.get("cookie").is_none_or(|cookie| cookie != "auth=TEST_TOKEN") {
                return (StatusCode::UNAUTHORIZED, Json(json!({"status":false})));
            }
            assert_eq!(body, json!({"pin":"0123", "name":"Test client"}));
            (StatusCode::OK, Json(json!({"status":true})))
        }));
    let mut tasks = JoinSet::new();
    tasks.spawn(async move {
        axum::serve(crate::tests::TlsListener::new(listener), admin).await.unwrap();
    });
    assert_eq!(submit_local_pin(port, "kfr-test", "TEST_PASSWORD", "0123", "Test client").await, Ok(()));
    tasks.shutdown().await;
}

#[test]
fn staged_windows_runtime_keeps_assets_and_managed_credentials() {
    let root = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let portable = root.path().join("sidecars/apollo");
    fs::create_dir_all(portable.join("assets/web")).unwrap();
    fs::write(portable.join("assets/web/index.html"), b"web assets").unwrap();
    fs::write(portable.join("sunshine.exe"), b"host executable").unwrap();
    fs::write(portable.join("zlib1.dll"), b"host dependency").unwrap();
    fs::create_dir(portable.join("config")).unwrap();
    fs::write(portable.join("config/admin.json"), b"personal credentials").unwrap();

    let host = ApolloHostSidecar::new(root.path().join("managed"), false);
    let managed = host.prepare().unwrap();
    let credentials = app_data(&managed.home).join("admin.json");
    let previous = fs::read(&credentials).unwrap();
    let exe = stage_windows_runtime(&portable.join("sunshine.exe"), &managed.home).unwrap();
    assert_eq!(exe, managed.home.join("sunshine.exe"));
    assert_eq!(fs::read(exe).unwrap(), b"host executable");
    assert_eq!(fs::read(managed.home.join("zlib1.dll")).unwrap(), b"host dependency");
    assert_eq!(fs::read(managed.home.join("assets/web/index.html")).unwrap(), b"web assets");
    assert_eq!(fs::read(credentials).unwrap(), previous);
    assert_eq!(fs::read(portable.join("config/admin.json")).unwrap(), b"personal credentials");
    assert!(managed.config.ends_with("kfr-apollo.conf"));
}

#[test]
fn managed_install_keeps_credential_and_config_files_private() {
    let root = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let personal = root.path().join("personal-sunshine.conf");
    fs::write(&personal, "personal settings").unwrap();
    let config_dir = root.path().join("KenFutRemote");
    let host = ApolloHostSidecar::new(config_dir.clone(), true);

    let managed = host.prepare().unwrap();
    let config = fs::read_to_string(config_dir.join("kfr-apollo.conf")).unwrap();
    for setting in [
        "origin_web_ui_allowed = pc",
        "upnp = disabled",
        "port = 47989",
        "fec_percentage = 20",
        "hevc_mode = 3",
        "av1_mode = 3",
        "min_threads = 2",
    ] {
        assert!(config.lines().any(|line| line == setting), "{setting}");
    }
    assert_eq!(
        config.contains("always_use_virtual_display = enabled"),
        cfg!(windows)
    );
    assert_eq!(fs::read_to_string(personal).unwrap(), "personal settings");
    assert!(managed.password.len() >= 32);
    assert!(host.prepare().unwrap().password == managed.password);
    let other = ApolloHostSidecar::new(root.path().join("other"), false);
    assert!(other.prepare().unwrap().password != managed.password);
    let credentials = fs::read_to_string(app_data(&managed.home).join("admin.json")).unwrap();
    assert!(!credentials.contains(&managed.password));
    assert!(!config.contains(&managed.password));
    let status =
        serde_json::to_string(&ApolloHostSidecar::new(config_dir, false).status()).unwrap();
    assert!(!status.contains(&managed.password));
    #[cfg(unix)]
    for path in [
        managed.home.join("admin-password"),
        app_data(&managed.home).join("admin.json"),
    ] {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}
