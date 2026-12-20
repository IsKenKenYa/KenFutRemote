use super::*;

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
    assert_eq!(
        boot["derp_ws_url"],
        "wss://example.test:21114/api/v1/relay/ws"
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
    assert_eq!(device["rendezvous_online"], false);
    assert_eq!(device["connection_state"], "heartbeat");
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
