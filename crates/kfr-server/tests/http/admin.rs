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

fn totp_code_for_step(secret: &[u8], step: u64) -> String {
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, secret);
    let tag = ring::hmac::sign(&key, &step.to_be_bytes());
    let tag = tag.as_ref();
    let offset = usize::from(tag[19] & 15);
    let truncated = u32::from_be_bytes(tag[offset..offset + 4].try_into().unwrap()) & 0x7fff_ffff;
    format!("{:06}", truncated % 1_000_000)
}

#[tokio::test]
async fn totp_setup_enable_login_and_disable_flow() {
    let dir = directory();
    let state = State::open(dir.path(), "example.test", ports(), false, 200, ADMIN_TOKEN)
        .await
        .unwrap();
    let router = state.router(None);
    let credentials = json!({"username": "totp-user", "password": PASSWORD});
    json_request(
        &router,
        "POST",
        "/api/v1/admin/users",
        Some(ADMIN_TOKEN),
        credentials.clone(),
        S::CREATED,
    )
    .await;
    let initial_login = json_request(&router, "POST", LOGIN, None, credentials.clone(), S::OK).await;
    assert_eq!(initial_login["user"]["totp_enabled"], false);
    let token = Some(text(&initial_login["token"]));

    let me = json_request(&router, "GET", "/api/v1/auth/me", token, Value::Null, S::OK).await;
    assert_eq!(me["totp_enabled"], false);

    // 未生成密钥前启用应返回 400。
    json_request(
        &router,
        "POST",
        "/api/v1/auth/totp/enable",
        token,
        json!({"code": "000000"}),
        S::BAD_REQUEST,
    )
    .await;

    let setup = json_request(
        &router,
        "POST",
        "/api/v1/auth/totp/setup",
        token,
        json!({}),
        S::OK,
    )
    .await;
    let secret_base32 = text(&setup["secret"]);
    let uri = text(&setup["otpauth_uri"]);
    assert!(uri.starts_with("otpauth://totp/KenFutRemote:totp-user?"));
    assert!(uri.contains(&format!("secret={secret_base32}")));
    assert_eq!(setup["issuer"], "KenFutRemote");
    assert_eq!(setup["account"], "totp-user");
    let secret_bytes = data_encoding::BASE32_NOPAD
        .decode(secret_base32.as_bytes())
        .unwrap();
    assert_eq!(secret_bytes.len(), 20);

    // 错误验证码应被拒绝，且状态保持未启用。
    json_request(
        &router,
        "POST",
        "/api/v1/auth/totp/enable",
        token,
        json!({"code": "bad"}),
        S::BAD_REQUEST,
    )
    .await;

    let current_step = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        / 30;
    // 使用相邻时间窗 step - 1 启用，避免与紧随其后的 step 登录撞在同一防重放窗口。
    let enable_code = totp_code_for_step(&secret_bytes, current_step - 1);
    let enabled = json_request(
        &router,
        "POST",
        "/api/v1/auth/totp/enable",
        token,
        json!({"code": enable_code}),
        S::OK,
    )
    .await;
    assert_eq!(enabled["totp_enabled"], true);

    let me = json_request(&router, "GET", "/api/v1/auth/me", token, Value::Null, S::OK).await;
    assert_eq!(me["totp_enabled"], true);

    // 已启用时禁止直接覆盖密钥。
    json_request(
        &router,
        "POST",
        "/api/v1/auth/totp/setup",
        token,
        json!({}),
        S::CONFLICT,
    )
    .await;

    // 登录缺少 TOTP 验证码时返回挑战。
    let challenge = json_request(&router, "POST", LOGIN, None, credentials.clone(), S::OK).await;
    assert_eq!(challenge["totp_required"], true);
    assert!(challenge["token"].is_null());

    // 提供有效 TOTP 验证码即可登录成功。
    let login_code = totp_code_for_step(&secret_bytes, current_step);
    let logged_in = json_request(
        &router,
        "POST",
        LOGIN,
        None,
        json!({"username": "totp-user", "password": PASSWORD, "totp_code": login_code}),
        S::OK,
    )
    .await;
    assert!(logged_in["token"].is_string());
    assert_eq!(logged_in["user"]["totp_enabled"], true);
    let new_token = Some(text(&logged_in["token"]));

    // 停用时缺少凭据或凭据错误均返回 400。
    json_request(
        &router,
        "POST",
        "/api/v1/auth/totp/disable",
        new_token,
        json!({}),
        S::BAD_REQUEST,
    )
    .await;
    json_request(
        &router,
        "POST",
        "/api/v1/auth/totp/disable",
        new_token,
        json!({"password": "wrong-password-123"}),
        S::BAD_REQUEST,
    )
    .await;

    // 校验密码通过后成功停用。
    let disabled = json_request(
        &router,
        "POST",
        "/api/v1/auth/totp/disable",
        new_token,
        json!({"password": PASSWORD}),
        S::OK,
    )
    .await;
    assert_eq!(disabled["totp_enabled"], false);

    let me = json_request(
        &router,
        "GET",
        "/api/v1/auth/me",
        new_token,
        Value::Null,
        S::OK,
    )
    .await;
    assert_eq!(me["totp_enabled"], false);

    // 停用后无需 TOTP 即可正常登录。
    let plain_login = json_request(&router, "POST", LOGIN, None, credentials, S::OK).await;
    assert!(plain_login["token"].is_string());
    assert_eq!(plain_login["user"]["totp_enabled"], false);

    // 启用与停用事件均写入审计日志。
    let logs = json_request(
        &router,
        "GET",
        "/api/v1/admin/audit-logs?limit=20",
        Some(ADMIN_TOKEN),
        Value::Null,
        S::OK,
    )
    .await;
    let actions: Vec<&str> = logs
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["action"].as_str())
        .collect();
    assert!(actions.contains(&"auth.totp.enable"));
    assert!(actions.contains(&"auth.totp.disable"));
}
