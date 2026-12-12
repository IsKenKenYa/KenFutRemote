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
async fn api_permissions_devices_and_signed_tickets() {
    let dir = directory();
    let state = State::open(dir.path(), "example.test", ports(), true, 200, ADMIN_TOKEN)
        .await
        .unwrap();
    let router = state.router(Some(&dir.path().join("absent")));
    let boot = json_request(
        &router,
        "GET",
        "/api/v1/bootstrap",
        None,
        Value::Null,
        S::OK,
    )
    .await;
    assert_eq!(boot["api_url"], "https://example.test:21114");
    assert_eq!(boot["id_server"], "example.test:21116");
    assert_eq!(boot["relay_server"], "example.test:21117");
    assert_eq!(
        boot["signal_ws_url"],
        "wss://example.test:21114/api/v1/signal/ws"
    );
    assert_eq!(boot["udp_relay_addr"], "example.test:21118");
    assert_eq!(boot["stun_addr"], "example.test:21116");
    let (url, fingerprint) = decode_access_code(text(&boot["access_code"])).unwrap();
    assert_eq!(url, "https://example.test:21114/api/v1/bootstrap");
    assert_eq!(
        fingerprint,
        data_encoding::HEXLOWER.encode(
            ring::digest::digest(&ring::digest::SHA256, text(&boot["public_key"]).as_bytes())
                .as_ref()
        )
    );
    assert_eq!(boot["allow_register"], false);
    assert_eq!(
        STANDARD.decode(text(&boot["public_key"])).unwrap().len(),
        32
    );
    let health = json_request(&router, "GET", "/healthz", None, Value::Null, S::OK).await;
    assert_eq!(health["status"], "ok");
    assert_eq!(boot["server_version"], health["version"]);
    let (status, html) = request(&router, "GET", "/admin", None, Value::Null).await;
    assert_eq!(status, S::OK);
    assert!(html.contains("admin UI assets are unavailable"));

    let alice = json!({"username": "alice", "password": PASSWORD});
    json_request(&router, "POST", REGISTER, None, alice.clone(), S::FORBIDDEN).await;
    json_request(
        &router,
        "POST",
        REGISTER,
        None,
        json!({"username": "", "password": "x"}),
        S::BAD_REQUEST,
    )
    .await;
    json_request(
        &router,
        "POST",
        REGISTER,
        None,
        json!({"username": "a".repeat(65), "password": PASSWORD}),
        S::BAD_REQUEST,
    )
    .await;
    let invite_path = format!("{ADMIN}/invites");
    json_request(
        &router,
        "POST",
        &invite_path,
        Some(ADMIN_TOKEN),
        json!({"max_uses": 0, "ttl_hours": 2}),
        S::BAD_REQUEST,
    )
    .await;
    let invite = json_request(
        &router,
        "POST",
        &invite_path,
        Some(ADMIN_TOKEN),
        json!({"max_uses": 1, "ttl_hours": 2, "note": "Test invitation"}),
        S::CREATED,
    )
    .await;
    assert_eq!(invite["max_uses"], 1);
    assert_eq!(invite["used_count"], 0);
    assert_eq!(invite["expires_at_unix"], invite["expires_at"]);
    let claimed = json!({"username": "alice", "password": PASSWORD, "invite_code": invite["code"]});
    let competing = json!({"username": "bob", "password": PASSWORD, "invite_code": invite["code"]});
    let (one, two) = tokio::join!(
        request(&router, "POST", REGISTER, None, claimed.clone()),
        request(&router, "POST", REGISTER, None, claimed),
    );
    assert!(matches!(
        (one.0, two.0),
        (S::CREATED, S::FORBIDDEN) | (S::FORBIDDEN, S::CREATED)
    ));
    json_request(&router, "POST", REGISTER, None, competing, S::FORBIDDEN).await;
    json_request(
        &router,
        "POST",
        LOGIN,
        None,
        json!({"username":"alice","password":"wrong-password"}),
        S::UNAUTHORIZED,
    )
    .await;
    let login = json_request(&router, "POST", LOGIN, None, alice.clone(), S::OK).await;
    let token = Some(text(&login["token"]));
    let login_user = &login["user"];
    assert_eq!(login_user["role"], "member");
    assert!(login_user.get("password_hash").is_none());
    assert_eq!(
        json_request(&router, "GET", "/api/v1/auth/me", token, Value::Null, S::OK).await,
        *login_user
    );
    let overview_path = format!("{ADMIN}/overview");
    json_request(
        &router,
        "GET",
        &overview_path,
        None,
        Value::Null,
        S::UNAUTHORIZED,
    )
    .await;
    json_request(
        &router,
        "GET",
        &overview_path,
        token,
        Value::Null,
        S::FORBIDDEN,
    )
    .await;

    let heartbeat = "/api/v1/devices/heartbeat";
    let devices = "/api/v1/devices";
    let ticket_path = "/api/v1/sessions/trust-ticket";
    let id = json!({"target_peer_id":"device-a"});
    json_request(
        &router,
        "POST",
        ticket_path,
        token,
        id.clone(),
        S::NOT_FOUND,
    )
    .await;
    let device = json_request(
        &router,
        "POST",
        heartbeat,
        token,
        json!({"peer_id":"device-a","name":"Computer","platform":"macOS"}),
        S::OK,
    )
    .await;
    assert_eq!(device["online"], true);
    assert_eq!(
        json_request(&router, "GET", devices, token, Value::Null, S::OK).await[0],
        device
    );
    let ticket = json_request(&router, "POST", ticket_path, token, id.clone(), S::OK).await;
    assert_eq!(ticket["caller_user_id"], login_user["id"]);
    assert_eq!(ticket["public_key"], boot["public_key"]);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    assert!((now + 119..=now + 120).contains(&ticket["exp"].as_u64().unwrap()));
    let payload = format!(
        "{{\"nonce\":{},\"caller_user_id\":{},\"target_peer_id\":{},\"exp\":{}}}",
        ticket["nonce"], ticket["caller_user_id"], ticket["target_peer_id"], ticket["exp"],
    );
    let signature =
        sign::Signature::from_bytes(&STANDARD.decode(text(&ticket["signature"])).unwrap()).unwrap();
    let key = sign::PublicKey::from_slice(&STANDARD.decode(text(&ticket["public_key"])).unwrap())
        .unwrap();
    assert!(sign::verify_detached(&signature, payload.as_bytes(), &key));
    assert!(!sign::verify_detached(
        &signature,
        payload.replace("device-a", "device-b").as_bytes(),
        &key
    ));

    // 旧设备先写入账号设备表，之后才登记自己的 rendezvous 公钥。
    sqlx::query("INSERT INTO rendezvous_keys (peer_id, uuid, pk) VALUES (?, ?, ?)")
        .bind("device-a")
        .bind(b"TEST_DEVICE_UUID".as_slice())
        .bind([42; 32].as_slice())
        .execute(&state.db)
        .await
        .unwrap();
    let bound_ticket = json_request(
        &router,
        "POST",
        ticket_path,
        token,
        json!({"target_peer_id":"device-a", "bind_target_key":true}),
        S::OK,
    )
    .await;
    assert_eq!(bound_ticket["target_public_key"], STANDARD.encode([42; 32]));
    let signed = format!(
        "{{\"nonce\":{},\"caller_user_id\":{},\"target_peer_id\":{},\"exp\":{},\"target_public_key\":{}}}",
        bound_ticket["nonce"],
        bound_ticket["caller_user_id"],
        bound_ticket["target_peer_id"],
        bound_ticket["exp"],
        bound_ticket["target_public_key"]
    );
    let signature =
        sign::Signature::from_bytes(&STANDARD.decode(text(&bound_ticket["signature"])).unwrap())
            .unwrap();
    assert!(sign::verify_detached(&signature, signed.as_bytes(), &key));

    let (status, _) = request(
        &router,
        "POST",
        "/api/sysinfo",
        token,
        json!({"id":"device-a","uuid":STANDARD.encode("TEST_DEVICE_UUID")}),
    )
    .await;
    assert_eq!(status, S::OK);
    let ticket = json_request(&router, "POST", ticket_path, token, id.clone(), S::OK).await;
    assert!(ticket.get("target_public_key").is_none());
    sqlx::query("UPDATE rendezvous_keys SET uuid = ? WHERE peer_id = ?")
        .bind(b"TEST_CONFLICTING_UUID".as_slice())
        .bind("device-a")
        .execute(&state.db)
        .await
        .unwrap();
    json_request(&router, "POST", ticket_path, token, id.clone(), S::CONFLICT).await;

    let settings = format!("{ADMIN}/settings");
    assert_eq!(
        json_request(
            &router,
            "GET",
            &settings,
            Some(ADMIN_TOKEN),
            Value::Null,
            S::OK
        )
        .await["relay_max_mbps_per_session"],
        200
    );
    json_request(
        &router,
        "PUT",
        &settings,
        Some(ADMIN_TOKEN),
        json!({"allow_register":true,"relay_max_mbps_per_session":0}),
        S::BAD_REQUEST,
    )
    .await;
    json_request(
        &router,
        "PUT",
        &settings,
        Some(ADMIN_TOKEN),
        json!({"allow_register":true,"relay_max_mbps_per_session":75}),
        S::OK,
    )
    .await;
    assert_eq!(state.relay.max_mbps.load(Ordering::Relaxed), 75);
    let bob = json!({"username": "bob", "password": PASSWORD});
    json_request(&router, "POST", REGISTER, None, bob.clone(), S::CREATED).await;
    let bob_login = json_request(&router, "POST", LOGIN, None, bob, S::OK).await;
    let bob = Some(text(&bob_login["token"]));
    assert_eq!(
        json_request(&router, "GET", devices, bob, Value::Null, S::OK).await,
        json!([])
    );
    json_request(
        &router,
        "POST",
        heartbeat,
        bob,
        json!({"peer_id":"device-a"}),
        S::CONFLICT,
    )
    .await;
    json_request(&router, "POST", ticket_path, bob, id.clone(), S::NOT_FOUND).await;

    let users = format!("{ADMIN}/users");
    let managed = json_request(
        &router,
        "POST",
        &users,
        Some(ADMIN_TOKEN),
        json!({"username":"manager","password":PASSWORD,"is_admin":true}),
        S::CREATED,
    )
    .await;
    assert_eq!(managed["is_admin"], true);
    assert_eq!(managed["enabled"], true);
    let manager = json_request(
        &router,
        "POST",
        LOGIN,
        None,
        json!({"username":"manager","password":PASSWORD}),
        S::OK,
    )
    .await;
    let manager = Some(text(&manager["token"]));
    let overview = json_request(&router, "GET", &overview_path, manager, Value::Null, S::OK).await;
    assert_eq!(overview["total_devices"], 1);
    assert_eq!(overview["online_devices"], 1);
    assert_eq!(overview["total_users"], 3);
    assert_eq!(overview["active_relay_sessions"], 0);
    assert_eq!(overview["active_udp_relay_sessions"], 0);
    for field in [
        "access_code",
        "signal_ws_url",
        "udp_relay_addr",
        "stun_addr",
    ] {
        assert_eq!(overview[field], boot[field]);
    }
    assert_eq!(
        json_request(&router, "GET", &users, manager, Value::Null, S::OK)
            .await
            .as_array()
            .unwrap()
            .len(),
        3
    );
    json_request(
        &router,
        "PATCH",
        &format!("{users}/{}", text(&managed["id"])),
        manager,
        json!({"is_admin":false}),
        S::CONFLICT,
    )
    .await;
    let member = json_request(
        &router,
        "PATCH",
        &format!("{users}/{}", text(&bob_login["user"]["id"])),
        manager,
        json!({"role":"member","is_admin":true,"enabled":false}),
        S::OK,
    )
    .await;
    assert_eq!(member["role"], "member");
    assert_eq!(member["disabled"], true);
    json_request(&router, "GET", devices, bob, Value::Null, S::UNAUTHORIZED).await;
    let admin_devices = format!("{ADMIN}/devices");
    let list = json_request(&router, "GET", &admin_devices, manager, Value::Null, S::OK).await;
    assert_eq!(list[0]["peer_id"], "device-a");
    assert_eq!(list[0]["device_name"], "Computer");
    assert_eq!(list[0]["owner_username"], "alice");
    assert!(list[0]["last_seen_unix"].is_i64());
    json_request(
        &router,
        "DELETE",
        &format!("{admin_devices}/device-a"),
        manager,
        Value::Null,
        S::NO_CONTENT,
    )
    .await;
    json_request(&router, "POST", ticket_path, token, id, S::NOT_FOUND).await;

    let invites = json_request(&router, "GET", &invite_path, manager, Value::Null, S::OK).await;
    assert_eq!(invites[0]["remaining_uses"], 0);
    assert_eq!(invites[0]["max_uses"], 1);
    assert_eq!(invites[0]["used_count"], 1);
    assert_eq!(invites[0]["note"], "Test invitation");
    json_request(
        &router,
        "DELETE",
        &format!("{invite_path}/{}", text(&invite["code"])),
        manager,
        Value::Null,
        S::NO_CONTENT,
    )
    .await;
    sqlx::query("INSERT INTO invites (code, remaining_uses, expires_at) VALUES (?, 3, ?)")
        .bind("TEST_LEGACY_INVITE")
        .bind(invite["expires_at"].as_i64().unwrap())
        .execute(&state.db)
        .await
        .unwrap();
    let legacy = json_request(&router, "GET", &invite_path, manager, Value::Null, S::OK).await;
    assert_eq!(legacy[0]["remaining_uses"], 3);
    assert_eq!(legacy[0]["max_uses"], 3);
    assert_eq!(legacy[0]["used_count"], 0);
    let audit = json_request(
        &router,
        "GET",
        &format!("{ADMIN}/audit-logs"),
        manager,
        Value::Null,
        S::OK,
    )
    .await;
    let entry = audit
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["action"] == "device.delete")
        .unwrap();
    assert!(entry["id"].is_string());
    assert_eq!(entry["actor"], "manager");
    assert_eq!(entry["target"], "device-a");
    assert_eq!(entry["target_name"], "Computer");
    json_request(
        &router,
        "POST",
        "/api/v1/auth/logout",
        token,
        Value::Null,
        S::NO_CONTENT,
    )
    .await;
    json_request(&router, "GET", devices, token, Value::Null, S::UNAUTHORIZED).await;

    let reopened = State::open(dir.path(), "example.test", ports(), true, 200, ADMIN_TOKEN)
        .await
        .unwrap();
    assert_eq!(reopened.relay.max_mbps.load(Ordering::Relaxed), 75);
    assert_eq!(reopened.info().public_key, state.info().public_key);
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

#[tokio::test]
async fn admin_create_user_persists_canonical_member_role() {
    let dir = directory();
    let state = State::open(dir.path(), "example.test", ports(), false, 200, ADMIN_TOKEN)
        .await
        .unwrap();
    let router = state.router(None);
    let path = "/api/v1/admin/users";
    let token = Some(ADMIN_TOKEN);
    for (username, role) in [("canonical", "member"), ("legacy", "user")] {
        let created = json_request(
            &router,
            "POST",
            path,
            token,
            json!({"username": username, "password": PASSWORD, "role": role}),
            S::CREATED,
        )
        .await;
        assert_eq!(created["role"], "member");
    }
    json_request(
        &router,
        "POST",
        path,
        token,
        json!({"username": "invalid", "password": PASSWORD, "role": "guest"}),
        S::BAD_REQUEST,
    )
    .await;
    let stored = json_request(&router, "GET", path, token, Value::Null, S::OK).await;
    let stored = stored.as_array().unwrap();
    assert_eq!(stored.len(), 2);
    assert!(stored.iter().all(|user| user["role"] == "member"));
}

#[tokio::test]
async fn admin_password_reset_revokes_sessions_and_changes_login() {
    let dir = directory();
    let state = State::open(dir.path(), "example.test", ports(), false, 200, ADMIN_TOKEN)
        .await
        .unwrap();
    let router = state.router(None);
    let admin = Some(ADMIN_TOKEN);
    let credentials = json!({"username": "member", "password": PASSWORD});
    let user = json_request(
        &router,
        "POST",
        "/api/v1/admin/users",
        admin,
        credentials.clone(),
        S::CREATED,
    )
    .await;
    let session = json_request(&router, "POST", LOGIN, None, credentials.clone(), S::OK).await;
    let route = format!("{ADMIN}/users/{}/password", text(&user["id"]));
    json_request(
        &router,
        "PUT",
        &route,
        admin,
        json!({"password": "short"}),
        S::BAD_REQUEST,
    )
    .await;
    let updated = json_request(
        &router,
        "PUT",
        &route,
        admin,
        json!({"password": "TEST_PASSWORD_replacement"}),
        S::OK,
    )
    .await;
    assert_eq!(updated["id"], user["id"]);
    assert_eq!(updated["username"], "member");
    json_request(
        &router,
        "GET",
        "/api/v1/devices",
        Some(text(&session["token"])),
        Value::Null,
        S::UNAUTHORIZED,
    )
    .await;
    json_request(&router, "POST", LOGIN, None, credentials, S::UNAUTHORIZED).await;
    let login = json_request(
        &router,
        "POST",
        LOGIN,
        None,
        json!({"username": "member", "password": "TEST_PASSWORD_replacement"}),
        S::OK,
    )
    .await;
    assert_eq!(login["user"]["role"], "member");
}

#[tokio::test]
async fn admin_role_change_keeps_an_enabled_administrator_and_is_audited() {
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use tower::ServiceExt;

    let dir = directory();
    let state = State::open(dir.path(), "example.test", ports(), false, 200, ADMIN_TOKEN)
        .await
        .unwrap();
    let router = state.router(None);
    let admin = Some(ADMIN_TOKEN);
    let user = json_request(
        &router,
        "POST",
        "/api/v1/admin/users",
        admin,
        json!({"username": "manager", "password": PASSWORD}),
        S::CREATED,
    )
    .await;
    let route = format!("{ADMIN}/users/{}/role", text(&user["id"]));
    let updated = json_request(
        &router,
        "PUT",
        &route,
        admin,
        json!({"role": "admin"}),
        S::OK,
    )
    .await;
    assert_eq!(updated["role"], "admin");
    json_request(
        &router,
        "PUT",
        &route,
        admin,
        json!({"role": "member"}),
        S::CONFLICT,
    )
    .await;
    let users = json_request(
        &router,
        "GET",
        "/api/v1/admin/users",
        admin,
        Value::Null,
        S::OK,
    )
    .await;
    assert_eq!(users[0]["role"], "admin");

    for (offset, action) in [(0, "user.role"), (1, "user.create")] {
        let response = router
            .clone()
            .oneshot(
                Request::get(format!("{ADMIN}/audit-logs?limit=1&offset={offset}"))
                    .header("authorization", format!("Bearer {ADMIN_TOKEN}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), S::OK);
        assert_eq!(response.headers()["x-total-count"], "2");
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let entries: Vec<Value> = serde_json::from_slice(&body).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["action"], action);
        assert_eq!(entries[0]["target"], user["id"]);
        assert_eq!(entries[0]["target_name"], "manager");
        assert!(!text(&entries[0]["detail"]).is_empty());
    }
}

#[tokio::test]
async fn totp_challenges_then_rejects_the_same_code() {
    let dir = directory();
    let state = State::open(dir.path(), "example.test", ports(), false, 200, ADMIN_TOKEN)
        .await
        .unwrap();
    let router = state.router(None);
    let profile = json_request(
        &router,
        "POST",
        "/api/v1/admin/users",
        Some(ADMIN_TOKEN),
        json!({"username":"protected","password":PASSWORD}),
        S::CREATED,
    )
    .await;
    const SECRET: &[u8] = b"12345678901234567890";
    sqlx::query("INSERT INTO user_totp_secrets(user_id, secret_base32, enabled) VALUES (?, ?, 1)")
        .bind(text(&profile["id"]))
        .bind(data_encoding::BASE32_NOPAD.encode(SECRET))
        .execute(&state.db)
        .await
        .unwrap();

    let challenge = json_request(
        &router,
        "POST",
        LOGIN,
        None,
        json!({"username":"protected","password":PASSWORD}),
        S::OK,
    )
    .await;
    assert_eq!(challenge["totp_required"], true);
    assert_eq!(challenge["requires_totp"], true);
    assert!(challenge["token"].is_null());
    let compat_challenge = json_request(
        &router,
        "POST",
        "/api/login",
        None,
        json!({"username":"protected","password":PASSWORD}),
        S::OK,
    )
    .await;
    assert_eq!(compat_challenge["totp_required"], true);
    assert_eq!(compat_challenge["type"], "tfa_check");
    assert_eq!(compat_challenge["tfa_type"], "totp");
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, SECRET);
    let tag = ring::hmac::sign(&key, &(seconds / 30).to_be_bytes());
    let tag = tag.as_ref();
    let offset = usize::from(tag[19] & 15);
    let truncated = u32::from_be_bytes(tag[offset..offset + 4].try_into().unwrap()) & 0x7fff_ffff;
    let code = format!("{:06}", truncated % 1_000_000);
    let credentials = json!({"username":"protected", "password":PASSWORD, "totp_code": code});
    let (one, two) = tokio::join!(
        request(&router, "POST", LOGIN, None, credentials.clone()),
        request(&router, "POST", LOGIN, None, credentials),
    );
    assert!(matches!(
        (one.0, two.0),
        (S::OK, S::UNAUTHORIZED) | (S::UNAUTHORIZED, S::OK)
    ));
}
