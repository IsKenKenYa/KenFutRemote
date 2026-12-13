#[path = "http/admin.rs"]
mod admin;
#[path = "http/permissions.rs"]
mod permissions;
mod support;

use std::{
    sync::atomic::Ordering,
    time::{SystemTime, UNIX_EPOCH},
};

use axum::http::StatusCode as S;
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use kfr_server::{Ports, State, decode_access_code};
use serde_json::{Value, json};
use sodiumoxide::crypto::sign;

use support::{ADMIN_TOKEN, directory, json_request, request};

const ADMIN: &str = "/api/v1/admin";
const LOGIN: &str = "/api/v1/auth/login";
const REGISTER: &str = "/api/v1/auth/register";
const PASSWORD: &str = "TEST_PASSWORD_123456";

#[tokio::test]
async fn mesh_config_is_scoped_to_the_authenticated_account() {
    let dir = directory();
    let state = State::open(dir.path(), "example.test", ports(), true, 200, ADMIN_TOKEN)
        .await
        .unwrap();
    let router = state.router(None);
    let path = "/api/v1/mesh/config";
    for token in [None, Some(ADMIN_TOKEN)] {
        let (status, _) = request(&router, "GET", path, token, Value::Null).await;
        assert_eq!(status, S::UNAUTHORIZED);
    }

    for username in ["mesh-member", "mesh-other"] {
        json_request(
            &router,
            "POST",
            "/api/v1/admin/users",
            Some(ADMIN_TOKEN),
            json!({"username": username, "password": PASSWORD}),
            S::CREATED,
        )
        .await;
    }
    let mut configs = Vec::new();
    for (username, query) in [
        ("mesh-member", "?peer_id=peer-a"),
        ("mesh-member", "?peer_id=peer-b"),
        ("mesh-other", ""),
    ] {
        let login = json_request(
            &router,
            "POST",
            LOGIN,
            None,
            json!({"username": username, "password": PASSWORD}),
            S::OK,
        )
        .await;
        let uri = format!("{path}{query}");
        let (status, body) = request(
            &router,
            "GET",
            &uri,
            Some(text(&login["token"])),
            Value::Null,
        )
        .await;
        assert_eq!(status, S::OK);
        configs.push(serde_json::from_str::<Value>(&body).unwrap());
    }
    let [a, b, other]: [_; 3] = configs.try_into().unwrap();
    assert!(a["network_name"] == b["network_name"]);
    assert!(a["network_secret"] == b["network_secret"]);
    assert!(a["network_name"] != other["network_name"]);
    assert!(a["network_secret"] != other["network_secret"]);
    let name = text(&a["network_name"]).strip_prefix("kfr-u-").unwrap();
    for (value, len) in [(name, 16), (text(&a["network_secret"]), 32)] {
        assert!(value.len() == len && value.bytes().all(|byte| byte.is_ascii_hexdigit()));
    }
    for config in [&a, &b] {
        let ip: std::net::Ipv4Addr = text(&config["mesh_ipv4"]).parse().unwrap();
        assert!(matches!(ip.octets(), [10, 144, _, _]));
        assert!(!matches!(
            ip.octets(),
            [10, 144, 0, 0 | 1] | [10, 144, 255, 255]
        ));
        assert_eq!(config["apollo_https_port"], 47984);
        assert_eq!(config["apollo_http_port"], 47989);
        assert!(config["peers"].is_array());
    }
    assert_ne!(a["mesh_ipv4"], b["mesh_ipv4"]);
    assert!(other["mesh_ipv4"].is_null());
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn ports() -> Ports {
    Ports {
        http: 21114,
        id: 21116,
        nat: 21115,
        relay: 21117,
        udp_relay: 21118,
    }
}

#[test]
fn rejects_malformed_access_codes() {
    let url = "https://example.test/api/v1/bootstrap";
    let fingerprint = "ab".repeat(32);
    let payload = json!({"u": url, "fp": fingerprint});
    let encoded = URL_SAFE_NO_PAD.encode(payload.to_string());
    assert_eq!(
        decode_access_code(&format!("kfr://{encoded}")).unwrap(),
        (url.to_owned(), fingerprint.clone())
    );

    for (case, code) in [
        ("missing prefix", encoded.clone()),
        ("wrong scheme", format!("https://{encoded}")),
        ("invalid base64url", "kfr://+/=invalid".to_owned()),
        ("empty payload", "kfr://".to_owned()),
        (
            "non-JSON payload",
            format!("kfr://{}", URL_SAFE_NO_PAD.encode("not JSON")),
        ),
    ] {
        assert!(decode_access_code(&code).is_err(), "accepted {case}");
    }

    for (case, payload) in [
        ("missing URL", json!({"fp": fingerprint})),
        ("missing fingerprint", json!({"u": url})),
        (
            "FTP URL",
            json!({"u": "ftp://example.test/bootstrap", "fp": fingerprint}),
        ),
        (
            "JavaScript URL",
            json!({"u": "javascript:void(0)", "fp": fingerprint}),
        ),
        ("missing host", json!({"u": "https://", "fp": fingerprint})),
        (
            "short fingerprint",
            json!({"u": url, "fp": &fingerprint[..62]}),
        ),
        (
            "long fingerprint",
            json!({"u": url, "fp": format!("{fingerprint}ab")}),
        ),
        (
            "non-hex fingerprint",
            json!({"u": url, "fp": "gz".repeat(32)}),
        ),
        (
            "uppercase fingerprint",
            json!({"u": url, "fp": fingerprint.to_uppercase()}),
        ),
    ] {
        let code = format!("kfr://{}", URL_SAFE_NO_PAD.encode(payload.to_string()));
        assert!(decode_access_code(&code).is_err(), "accepted {case}");
    }
}

#[tokio::test]
async fn bridge_contract_and_static_assets() {
    let dir = directory();
    let dist = dir.path().join("dist");
    std::fs::create_dir_all(dist.join("assets")).unwrap();
    std::fs::write(dist.join("index.html"), "<main>Test admin</main>").unwrap();
    std::fs::write(dist.join("assets/main.js"), "export const test = 1;").unwrap();
    let state = State::open(dir.path(), "127.0.0.1", ports(), false, 200, ADMIN_TOKEN)
        .await
        .unwrap();
    let router = state.router(Some(&dist));
    for path in ["/admin", "/admin/", "/admin/settings"] {
        let (_, body) = request(&router, "GET", path, None, Value::Null).await;
        assert!(body.contains("Test admin"), "{path}: {body}");
    }
    for path in ["/assets/main.js", "/admin/assets/main.js"] {
        let (_, body) = request(&router, "GET", path, None, Value::Null).await;
        assert!(body.contains("export const test"));
    }
    let credentials = json!({"username":"bridge", "password":PASSWORD});
    json_request(
        &router,
        "POST",
        "/api/v1/admin/users",
        Some(ADMIN_TOKEN),
        credentials.clone(),
        S::CREATED,
    )
    .await;
    let session = json_request(&router, "POST", "/api/login", None, credentials, S::OK).await;
    assert_eq!(session["type"], "access_token");
    let token = Some(text(&session["access_token"]));
    let (status, reply) = request(
        &router,
        "POST",
        "/api/sysinfo",
        token,
        json!({"id":"bridge-id","hostname":"Test host","os":"macOS","uuid":STANDARD.encode("TEST_ID")}),
    )
    .await;
    assert_eq!(status, S::OK);
    assert_eq!(reply, "SYSINFO_UPDATED");
    let book = json_request(&router, "POST", "/api/ab/personal", token, json!({}), S::OK).await;
    let guid = text(&book["guid"]);
    json_request(
        &router,
        "POST",
        &format!("/api/ab/peer/add/{guid}"),
        token,
        json!({"id":"bridge-id","alias":"Local"}),
        S::OK,
    )
    .await;
    let peers_path = format!("/api/ab/peers?ab={guid}&current=1&pageSize=100");
    let peers = json_request(&router, "POST", &peers_path, token, json!({}), S::OK).await;
    assert_eq!(peers["data"][0]["alias"], "Local");
    let peers_get = json_request(&router, "GET", &peers_path, token, Value::Null, S::OK).await;
    assert_eq!(peers_get, peers);
    let updated = json_request(
        &router,
        "POST",
        "/api/ab/personal",
        token,
        json!({"peers":[{"id":"test-id"}],"tags":["Team"]}),
        S::OK,
    )
    .await;
    assert_eq!(updated["peers"][0]["id"], "test-id");
    let get = json_request(
        &router,
        "GET",
        "/api/ab/personal",
        token,
        Value::Null,
        S::OK,
    )
    .await;
    assert_eq!(get, updated);
    json_request(
        &router,
        "POST",
        "/api/ab/personal",
        token,
        json!({"peers":[{}]}),
        S::BAD_REQUEST,
    )
    .await;
    assert_eq!(
        json_request(
            &router,
            "GET",
            "/api/ab/personal",
            token,
            Value::Null,
            S::OK
        )
        .await,
        updated
    );
    json_request(
        &router,
        "GET",
        "/api/ab/personal",
        None,
        Value::Null,
        S::UNAUTHORIZED,
    )
    .await;
}
