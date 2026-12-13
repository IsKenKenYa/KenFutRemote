use super::*;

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
