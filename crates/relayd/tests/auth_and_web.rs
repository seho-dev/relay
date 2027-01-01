use futures_util::StreamExt;
use poem::{
    http::{header, StatusCode},
    listener::{Acceptor, Listener, TcpListener},
    test::TestClient,
    Body,
};
use relayd::{Kernel, RuntimeConfig};
use serde_json::{json, Value};
use std::{path::Path, sync::Arc, time::Duration};
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};

fn default_config(web_dir: &Path) -> RuntimeConfig {
    RuntimeConfig {
        web_dir: web_dir.to_path_buf(),
        ..RuntimeConfig::default()
    }
}

#[tokio::test]
async fn invalid_listen_env_fails_before_initialization() {
    use std::ffi::OsString;
    #[cfg(unix)]
    use std::os::unix::ffi::OsStringExt;

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    for (listen, expected) in [
        (OsString::new(), "RELAY_LISTEN must not be empty"),
        (" \t".into(), "RELAY_LISTEN must not be empty"),
        #[cfg(unix)]
        (
            OsString::from_vec(vec![0xff]),
            "RELAY_LISTEN must be valid Unicode",
        ),
    ] {
        let output = tokio::time::timeout(
            Duration::from_secs(5),
            tokio::process::Command::new(env!("CARGO_BIN_EXE_relayd"))
                .env_clear()
                .env("RELAY_DATA_DIR", &data)
                .env("RELAY_PLUGIN_DIR", dir.path().join("plugins"))
                .env("RELAY_LISTEN", listen)
                .kill_on_drop(true)
                .output(),
        )
        .await
        .expect("invalid listen config must exit")
        .unwrap();
        assert!(!output.status.success());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(expected), "{stderr}");
        assert!(!data.exists());
    }
}

#[tokio::test]
async fn non_loopback_bind_requires_auth_credential() {
    let dir = tempfile::tempdir().unwrap();
    let web_dir = dir.path().join("web");
    let config = RuntimeConfig {
        listen_override: Some("0.0.0.0:3000".into()),
        web_dir: web_dir.clone(),
        ..RuntimeConfig::default()
    };
    let err = Kernel::open_with_config(dir.path(), dir.path().join("plugins"), config)
        .await
        .err()
        .expect("non-loopback bind without password must fail");
    assert!(
        err.to_string().contains("without an access password"),
        "unexpected error: {err:#}"
    );

    let allowed = RuntimeConfig {
        listen_override: Some("0.0.0.0:3000".into()),
        auth_token_override: Some("super-secret-token".into()),
        web_dir,
        ..RuntimeConfig::default()
    };
    let kernel = Kernel::open_with_config(dir.path(), dir.path().join("plugins"), allowed)
        .await
        .unwrap();
    assert_eq!(kernel.effective_listen_addr().to_string(), "0.0.0.0:3000");
    kernel.shutdown().await;
}

#[tokio::test]
async fn auth_middleware_login_cookie_csrf_and_rate_limit() {
    let dir = tempfile::tempdir().unwrap();
    let web_dir = dir.path().join("web");
    let config = RuntimeConfig {
        auth_token_override: Some("relay-test-secret".into()),
        trust_proxy: true,
        web_dir,
        ..RuntimeConfig::default()
    };
    let kernel = Kernel::open_with_config(dir.path(), dir.path().join("plugins"), config)
        .await
        .unwrap();
    let client = TestClient::new(relayd::web::app(kernel.clone()));

    // Public endpoints stay reachable without auth.
    client
        .get("/api/version?requirement=%3E%3D0.1.0")
        .send()
        .await
        .assert_status_is_ok();
    let status = client.get("/api/auth/status").send().await;
    status.assert_status_is_ok();
    status.assert_header("cache-control", "no-store");
    status
        .assert_json(json!({"authRequired": true, "authenticated": false}))
        .await;

    // Protected endpoints reject unauthenticated requests before reading body.
    let plugins_resp = client.get("/api/plugins").send().await;
    plugins_resp.assert_status(StatusCode::UNAUTHORIZED);
    plugins_resp.assert_header("cache-control", "no-store");
    assert!(plugins_resp
        .0
        .headers()
        .contains_key(header::WWW_AUTHENTICATE));
    client
        .get("/api/config")
        .send()
        .await
        .assert_status(StatusCode::UNAUTHORIZED);

    client
        .post("/api/auth/session")
        .body(Body::from_bytes_stream(futures_util::stream::iter([Ok::<
            _,
            std::io::Error,
        >(
            vec![b' '; 8193],
        )])))
        .content_type("application/json")
        .send()
        .await
        .assert_status(StatusCode::PAYLOAD_TOO_LARGE);
    client
        .post("/api/auth/session")
        .body(r#"{"password":"relay-test-secret"}"#)
        .send()
        .await
        .assert_status(StatusCode::UNSUPPORTED_MEDIA_TYPE);
    client
        .post("/api/auth/session")
        .body_json(&json!({"password": "relay-test-secret", "unexpected": true}))
        .send()
        .await
        .assert_status(StatusCode::BAD_REQUEST);

    client
        .post("/api/plugin-installations/upload")
        .content_type("application/gzip")
        .body(vec![0u8; 32])
        .send()
        .await
        .assert_status(StatusCode::UNAUTHORIZED);

    // Login with trusted X-Forwarded-Proto: https sets Secure cookie.
    let login = client
        .post("/api/auth/session")
        .header("x-forwarded-proto", "https")
        .header("x-forwarded-for", "203.0.113.10")
        .body_json(&json!({"password": "relay-test-secret"}))
        .send()
        .await;
    login.assert_status_is_ok();
    login.assert_header("cache-control", "no-store");
    let set_cookie = login
        .0
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert!(set_cookie.contains("HttpOnly"));
    assert!(set_cookie.contains("SameSite=Lax"));
    assert!(set_cookie.contains("Secure"));
    let cookie_pair = set_cookie.split(';').next().unwrap().to_owned();
    let body: Value = login.0.into_body().into_json().await.unwrap();
    let token = body["token"].as_str().unwrap().to_owned();

    // Bearer access works and includes no-store.
    let authed = client
        .get("/api/plugins")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await;
    authed.assert_status_is_ok();
    authed.assert_header("cache-control", "no-store");

    // Raw env token fallback also works for scripts.
    client
        .get("/api/plugins")
        .header(header::AUTHORIZATION, "Bearer relay-test-secret")
        .send()
        .await
        .assert_status_is_ok();

    // Cookie CSRF check rejects mismatched Origin or cross-site Sec-Fetch-Site on writes.
    client
        .patch("/api/config")
        .header(header::COOKIE, &cookie_pair)
        .header(header::HOST, "relay.example.com")
        .header(header::ORIGIN, "https://evil.example")
        .body_json(&json!({}))
        .send()
        .await
        .assert_status(StatusCode::FORBIDDEN);
    client
        .patch("/api/config")
        .header(header::COOKIE, &cookie_pair)
        .header(header::HOST, "relay.example.com")
        .header("sec-fetch-site", "cross-site")
        .body_json(&json!({}))
        .send()
        .await
        .assert_status(StatusCode::FORBIDDEN);

    // Same-origin Cookie write succeeds (and env-managed fields return 409).
    client
        .patch("/api/config")
        .header(header::COOKIE, &cookie_pair)
        .header("x-forwarded-proto", "https")
        .header("x-forwarded-host", "relay.example.com")
        .header(header::ORIGIN, "https://relay.example.com")
        .body_json(&json!({"auth": {"password": "another-password"}}))
        .send()
        .await
        .assert_status(StatusCode::CONFLICT);

    // Auth status reflects authenticated cookie.
    client
        .get("/api/auth/status")
        .header(header::COOKIE, &cookie_pair)
        .send()
        .await
        .assert_json(json!({"authRequired": true, "authenticated": true}))
        .await;

    // Rate limiting locks out repeated failed logins from the same IP.
    for attempt in 0..4 {
        let resp = client
            .post("/api/auth/session")
            .header("x-forwarded-for", "203.0.113.99")
            .body_json(&json!({"password": "wrong-password"}))
            .send()
            .await;
        resp.assert_status(StatusCode::UNAUTHORIZED);
        assert!(attempt < 4);
    }
    let blocked = client
        .post("/api/auth/session")
        .header("x-forwarded-for", "203.0.113.99")
        .body_json(&json!({"password": "wrong-password"}))
        .send()
        .await;
    blocked.assert_status(StatusCode::TOO_MANY_REQUESTS);
    assert!(blocked.0.headers().contains_key(header::RETRY_AFTER));
    let blocked_status = client
        .get("/api/auth/status")
        .header("x-forwarded-for", "203.0.113.99")
        .header(header::AUTHORIZATION, "Bearer invalid-credential")
        .send()
        .await;
    blocked_status.assert_status(StatusCode::TOO_MANY_REQUESTS);
    assert!(blocked_status.0.headers().contains_key(header::RETRY_AFTER));

    // A different IP is unaffected.
    client
        .post("/api/auth/session")
        .header("x-forwarded-for", "203.0.113.100")
        .body_json(&json!({"password": "relay-test-secret"}))
        .send()
        .await
        .assert_status_is_ok();

    drop(client);
    kernel.shutdown().await;
}

#[tokio::test]
async fn settings_password_persists_sessions_across_restart_and_invalidates_on_change() {
    let dir = tempfile::tempdir().unwrap();
    let plugins = dir.path().join("plugins");
    let web_dir = dir.path().join("web");
    let kernel = Kernel::open_with_config(dir.path(), &plugins, default_config(&web_dir))
        .await
        .unwrap();
    let client = TestClient::new(relayd::web::app(kernel.clone()));

    // Enabling LAN access without password fails with 400.
    client
        .patch("/api/config")
        .body_json(&json!({"network": {"allowLan": true}}))
        .send()
        .await
        .assert_status(StatusCode::BAD_REQUEST);

    // Atomic enable + password succeeds and never leaks passwordHash.
    let updated = client
        .patch("/api/config")
        .body_json(&json!({
            "network": {"allowLan": true, "port": 3123},
            "auth": {"password": "my-lan-password"},
            "web": {"enabled": true}
        }))
        .send()
        .await;
    updated.assert_status_is_ok();
    let view: Value = updated.0.into_body().into_json().await.unwrap();
    assert_eq!(view["network"]["allowLan"], true);
    assert_eq!(view["network"]["port"], 3123);
    assert_eq!(view["network"]["effectiveListen"], "127.0.0.1:3000");
    assert_eq!(view["network"]["requiresAuth"], true);
    assert_eq!(view["auth"]["hasPassword"], true);
    assert_eq!(view["auth"]["authRequired"], false);
    assert!(view["auth"].get("passwordHash").is_none());
    assert_eq!(view["web"]["enabled"], true);
    assert_eq!(view["web"]["effectiveEnabled"], false);

    // Clearing password while LAN access is enabled fails with 400.
    client
        .patch("/api/config")
        .body_json(&json!({"auth": {"password": null}}))
        .send()
        .await
        .assert_status(StatusCode::BAD_REQUEST);

    drop(client);
    kernel.shutdown().await;
    drop(kernel);

    // Restart with the saved settings.json (use loopback override so we don't bind 0.0.0.0:3123 in tests).
    let restart_cfg = RuntimeConfig {
        listen_override: Some("127.0.0.1:0".into()),
        web_dir: web_dir.clone(),
        ..RuntimeConfig::default()
    };
    let kernel = Kernel::open_with_config(dir.path(), &plugins, restart_cfg.clone())
        .await
        .unwrap();
    let client = TestClient::new(relayd::web::app(kernel.clone()));
    client
        .get("/api/plugins")
        .send()
        .await
        .assert_status(StatusCode::UNAUTHORIZED);

    // A configured raw password works before any login has populated the verification cache.
    client
        .get("/api/auth/status")
        .header(header::AUTHORIZATION, "Bearer my-lan-password")
        .send()
        .await
        .assert_json(json!({"authRequired": true, "authenticated": true}))
        .await;

    let login = client
        .post("/api/auth/session")
        .body_json(&json!({"password": "my-lan-password"}))
        .send()
        .await;
    login.assert_status_is_ok();
    let body: Value = login.0.into_body().into_json().await.unwrap();
    let token = body["token"].as_str().unwrap().to_owned();

    drop(client);
    kernel.shutdown().await;
    drop(kernel);

    // Restarting with the SAME password keeps the session token valid.
    let kernel = Kernel::open_with_config(dir.path(), &plugins, restart_cfg.clone())
        .await
        .unwrap();
    let client = TestClient::new(relayd::web::app(kernel.clone()));
    client
        .get("/api/plugins")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .assert_status_is_ok();

    // Changing password and restarting invalidates old session token.
    client
        .patch("/api/config")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body_json(&json!({"auth": {"password": "rotated-password"}}))
        .send()
        .await
        .assert_status_is_ok();
    client
        .get("/api/auth/status")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .assert_json(json!({"authRequired": true, "authenticated": true}))
        .await;
    drop(client);
    kernel.shutdown().await;
    drop(kernel);

    let kernel = Kernel::open_with_config(dir.path(), &plugins, restart_cfg)
        .await
        .unwrap();
    let client = TestClient::new(relayd::web::app(kernel.clone()));
    client
        .get("/api/plugins")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .assert_status(StatusCode::UNAUTHORIZED);
    drop(client);
    kernel.shutdown().await;
}

#[tokio::test]
async fn connected_websocket_does_not_hold_data_directory_lock() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let plugins = data.join("plugins");
    let kernel = Kernel::open(data, &plugins).await.unwrap();
    let acceptor = TcpListener::bind("127.0.0.1:0")
        .into_acceptor()
        .await
        .unwrap();
    let addr = *acceptor.local_addr()[0].as_socket_addr().unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(
        poem::Server::new_with_acceptor(acceptor).run_with_graceful_shutdown(
            relayd::web::app(kernel.clone()),
            async { stopped.await.unwrap() },
            Some(Duration::from_secs(1)),
        ),
    );
    let (socket, _) = tokio::time::timeout(
        Duration::from_secs(5),
        tokio_tungstenite::connect_async(format!("ws://{addr}/ws")),
    )
    .await
    .unwrap()
    .unwrap();

    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    kernel.shutdown().await;
    drop(kernel);

    let reopened = Kernel::open(data, &plugins).await.unwrap();
    drop(socket);
    reopened.shutdown().await;
}

#[tokio::test]
async fn websocket_auth_origin_ticket_and_logout_revocation() {
    let dir = tempfile::tempdir().unwrap();
    let config = RuntimeConfig {
        auth_token_override: Some("ws-secret-token".into()),
        web_dir: dir.path().join("web"),
        ..RuntimeConfig::default()
    };
    let kernel: Arc<Kernel> =
        Kernel::open_with_config(dir.path(), dir.path().join("plugins"), config)
            .await
            .unwrap();
    let acceptor = TcpListener::bind("127.0.0.1:0")
        .into_acceptor()
        .await
        .unwrap();
    let addr = acceptor.local_addr()[0].as_socket_addr().cloned().unwrap();
    let server = tokio::spawn(
        poem::Server::new_with_acceptor(acceptor).run(relayd::web::app(kernel.clone())),
    );
    let client = TestClient::new(relayd::web::app(kernel.clone()));

    // Unauthenticated WS upgrade is rejected with 401.
    let err = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
        .await
        .expect_err("unauthenticated ws must fail");
    assert!(err.to_string().contains("401"), "unexpected err: {err}");

    // Cross-origin WS upgrade is rejected with 403.
    let mut bad_origin = format!("ws://{addr}/ws").into_client_request().unwrap();
    bad_origin
        .headers_mut()
        .insert("Origin", "https://evil.example".parse().unwrap());
    let err = tokio_tungstenite::connect_async(bad_origin)
        .await
        .expect_err("cross-origin ws must fail");
    assert!(err.to_string().contains("403"), "unexpected err: {err}");

    // Login and issue single-use ticket.
    let login = client
        .post("/api/auth/session")
        .body_json(&json!({"password": "ws-secret-token"}))
        .send()
        .await;
    let body: Value = login.0.into_body().into_json().await.unwrap();
    let token = body["token"].as_str().unwrap().to_owned();
    let ticket_resp = client
        .post("/api/ws-ticket")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await;
    ticket_resp.assert_status_is_ok();
    let ticket_body: Value = ticket_resp.0.into_body().into_json().await.unwrap();
    let ticket = ticket_body["ticket"].as_str().unwrap().to_owned();

    // First ticket use succeeds.
    let (mut socket, _) =
        tokio_tungstenite::connect_async(format!("ws://{addr}/ws?ticket={ticket}"))
            .await
            .expect("valid ticket must upgrade");

    // Second ticket use fails with 401.
    let replay = tokio_tungstenite::connect_async(format!("ws://{addr}/ws?ticket={ticket}"))
        .await
        .expect_err("ticket replay must fail");
    assert!(
        replay.to_string().contains("401"),
        "unexpected err: {replay}"
    );

    // Logging out revokes the session and closes active WS with code 4001.
    client
        .post("/api/auth/logout")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .assert_status_is_ok();

    let close_msg = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(Ok(msg)) = socket.next().await {
            if let Message::Close(frame) = msg {
                return frame;
            }
        }
        None
    })
    .await
    .expect("socket should close on logout")
    .expect("expected close frame");
    assert_eq!(u16::from(close_msg.code), 4001);

    // Bearer WS works when valid, Cookie WS works with same-origin Origin.
    let login2 = client
        .post("/api/auth/session")
        .body_json(&json!({"password": "ws-secret-token"}))
        .send()
        .await;
    let set_cookie = login2
        .0
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let mut cookie_req = format!("ws://{addr}/ws").into_client_request().unwrap();
    cookie_req
        .headers_mut()
        .insert("Cookie", set_cookie.parse().unwrap());
    cookie_req
        .headers_mut()
        .insert("Origin", format!("http://{addr}").parse().unwrap());
    let (cookie_ws, _) = tokio_tungstenite::connect_async(cookie_req)
        .await
        .expect("cookie ws with same-origin must succeed");
    drop(cookie_ws);

    server.abort();
    kernel.shutdown().await;
}

#[tokio::test]
async fn logout_persists_independent_sessions_and_preserves_csrf() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let config = RuntimeConfig {
        auth_token_override: Some("logout-test-token".into()),
        web_dir: data.join("web"),
        ..RuntimeConfig::default()
    };
    let kernel = Kernel::open_with_config(data, data.join("plugins"), config.clone())
        .await
        .unwrap();
    let client = TestClient::new(relayd::web::app(kernel.clone()));

    let mut sessions = Vec::new();
    for _ in 0..3 {
        let response = client
            .post("/api/auth/session")
            .body_json(&json!({"password": "logout-test-token"}))
            .send()
            .await;
        response.assert_status_is_ok();
        let value: Value = response.0.into_body().into_json().await.unwrap();
        sessions.push(value["token"].as_str().unwrap().to_owned());
    }
    let [first, second, third] = sessions.as_slice() else {
        panic!()
    };
    let cookie = format!("relay_session={first}");
    client
        .get("/api/auth/status")
        .header(header::COOKIE, &cookie)
        .header(header::AUTHORIZATION, "Bearer invalid-credential")
        .send()
        .await
        .assert_json(json!({"authRequired": true, "authenticated": false}))
        .await;
    client
        .get("/api/plugins")
        .header(header::COOKIE, &cookie)
        .header(header::AUTHORIZATION, "Bearer invalid-credential")
        .send()
        .await
        .assert_status(StatusCode::UNAUTHORIZED);

    for bearer in [None, Some("Bearer invalid-credential")] {
        let request = client
            .post("/api/auth/logout")
            .header(header::COOKIE, &cookie)
            .header("sec-fetch-site", "cross-site");
        let request = if let Some(bearer) = bearer {
            request.header(header::AUTHORIZATION, bearer)
        } else {
            request
        };
        request.send().await.assert_status(StatusCode::FORBIDDEN);
    }
    client
        .get("/api/plugins")
        .header(header::COOKIE, &cookie)
        .send()
        .await
        .assert_status_is_ok();

    let sidecar = data.join("session-revocations.json");
    std::fs::create_dir(&sidecar).unwrap();
    client
        .post("/api/auth/logout")
        .header(header::COOKIE, &cookie)
        .send()
        .await
        .assert_status(StatusCode::INTERNAL_SERVER_ERROR);
    client
        .get("/api/plugins")
        .header(header::COOKIE, &cookie)
        .send()
        .await
        .assert_status_is_ok();
    std::fs::remove_dir(&sidecar).unwrap();

    let (first_logout, second_logout) = tokio::join!(
        client
            .post("/api/auth/logout")
            .header(header::COOKIE, &cookie)
            .send(),
        client
            .post("/api/auth/logout")
            .header(header::AUTHORIZATION, format!("Bearer {second}"))
            .send(),
    );
    for logout in [first_logout, second_logout] {
        logout.assert_status_is_ok();
        assert!(logout.0.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .contains("Max-Age=0"));
        logout.assert_json(json!({"ok": true})).await;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            sidecar.metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    drop(client);
    kernel.shutdown().await;
    drop(kernel);

    let kernel = Kernel::open_with_config(data, data.join("plugins"), config)
        .await
        .unwrap();
    let client = TestClient::new(relayd::web::app(kernel.clone()));
    for token in [first, second] {
        client
            .get("/api/plugins")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .send()
            .await
            .assert_status(StatusCode::UNAUTHORIZED);
        client
            .post("/api/auth/logout")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .send()
            .await
            .assert_json(json!({"ok": true}))
            .await;
    }
    for (name, value) in [
        (header::AUTHORIZATION, format!("Bearer {first}")),
        (header::COOKIE, cookie),
    ] {
        for _ in 0..5 {
            let status = client
                .get("/api/auth/status")
                .header(name.clone(), &value)
                .send()
                .await;
            status.assert_status_is_ok();
            status
                .assert_json(json!({"authRequired": true, "authenticated": false}))
                .await;
        }
    }
    client
        .post("/api/auth/session")
        .body_json(&json!({"password": "logout-test-token"}))
        .send()
        .await
        .assert_status_is_ok();
    client
        .get("/api/plugins")
        .header(header::AUTHORIZATION, format!("Bearer {third}"))
        .send()
        .await
        .assert_status_is_ok();
    drop(client);
    kernel.shutdown().await;
}

#[tokio::test]
async fn external_web_dir_respects_flag_headers_and_blocks_traversal() {
    let dir = tempfile::tempdir().unwrap();
    let web_dir = dir.path().join("web");
    let assets_dir = web_dir.join("assets");
    std::fs::create_dir_all(&assets_dir).unwrap();
    std::fs::write(web_dir.join("index.html"), "<html>Relay Web</html>").unwrap();
    for name in ["app.a2e6b0e84b.js", "app.js", "app.abc123.js"] {
        std::fs::write(assets_dir.join(name), "console.log('ok');").unwrap();
    }
    let outside_secret = dir.path().join("outside.txt");
    std::fs::write(&outside_secret, "TOP-SECRET").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside_secret, web_dir.join("escape.txt")).unwrap();

    // Disabled by default -> 404.
    let disabled_kernel = Kernel::open_with_config(
        dir.path(),
        dir.path().join("plugins"),
        default_config(&web_dir),
    )
    .await
    .unwrap();
    let disabled_client = TestClient::new(relayd::web::app(disabled_kernel.clone()));
    disabled_client
        .get("/")
        .send()
        .await
        .assert_status(StatusCode::NOT_FOUND);
    let settings_resp = disabled_client.get("/api/config").send().await;
    settings_resp.assert_status_is_ok();
    let settings_json: Value = settings_resp.0.into_body().into_json().await.unwrap();
    assert_eq!(settings_json["web"]["dirReady"], true);
    assert_eq!(settings_json["web"]["effectiveEnabled"], false);
    drop(disabled_client);
    disabled_kernel.shutdown().await;
    drop(disabled_kernel);

    // Enabled -> serves index.html (no-cache) and hashed assets (immutable).
    let enabled_cfg = RuntimeConfig {
        web_enabled_override: Some(true),
        web_dir: web_dir.clone(),
        ..RuntimeConfig::default()
    };
    let kernel = Kernel::open_with_config(dir.path(), dir.path().join("plugins"), enabled_cfg)
        .await
        .unwrap();
    let client = TestClient::new(relayd::web::app(kernel.clone()));

    let index = client.get("/").send().await;
    index.assert_status_is_ok();
    index.assert_header("cache-control", "no-cache");
    index.assert_header("x-content-type-options", "nosniff");
    index.assert_header("x-frame-options", "DENY");
    index.assert_text("<html>Relay Web</html>").await;

    let js = client.get("/assets/app.a2e6b0e84b.js").send().await;
    js.assert_status_is_ok();
    js.assert_header("cache-control", "public, max-age=31536000, immutable");
    js.assert_text("console.log('ok');").await;

    for path in ["/assets/app.js", "/assets/app.abc123.js"] {
        let js = client.get(path).send().await;
        js.assert_status_is_ok();
        js.assert_header("cache-control", "public, max-age=3600");
    }

    // Traversal, symlink escape, and API/WS namespace isolation.
    std::fs::create_dir(web_dir.join("api")).unwrap();
    std::fs::write(web_dir.join("api/settings"), "not an API response").unwrap();
    for blocked in [
        "/../outside.txt",
        "/assets/../../outside.txt",
        "/escape.txt",
        "/api/missing",
        "/api/settings",
        "/ws/missing",
    ] {
        client
            .get(blocked)
            .send()
            .await
            .assert_status(StatusCode::NOT_FOUND);
    }
    client
        .patch("/api/settings")
        .body_json(&json!({}))
        .send()
        .await
        .assert_status(StatusCode::NOT_FOUND);

    drop(client);
    kernel.shutdown().await;
}
