use std::{
    io::Read,
    path::Path,
    process::{Child, Command, Stdio},
    sync::Arc,
    time::Duration,
};

use futures_util::{SinkExt, StreamExt};
use rustls::{
    ClientConfig, RootCertStore,
    pki_types::{CertificateDer, ServerName, pem::PemObject},
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::{sleep, timeout},
};
use tokio_rustls::{TlsConnector, client::TlsStream};
use tokio_tungstenite::{client_async, tungstenite::Message};

const PASSWORD: &str = "TEST_PASSWORD_initial";

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        self.0.kill().ok();
        self.0.wait().ok();
    }
}

fn cli(dir: &Path, args: &[&str]) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_kfrs"))
        .args(args)
        .arg("--data-dir")
        .arg(dir)
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

async fn tls_stream(dir: &Path, port: u16) -> TlsStream<TcpStream> {
    let mut roots = RootCertStore::empty();
    roots
        .add(CertificateDer::from_pem_file(dir.join("kfrs-tls.pem")).unwrap())
        .unwrap();
    let connector = TlsConnector::from(Arc::new(
        ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth(),
    ));
    let tcp = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    connector
        .connect(ServerName::try_from("127.0.0.1").unwrap(), tcp)
        .await
        .unwrap()
}

async fn https(
    dir: &Path,
    port: u16,
    method: &str,
    path: &str,
    token: Option<&str>,
    json: Value,
) -> (u16, Value) {
    let mut tls = tls_stream(dir, port).await;
    let bearer = token.map_or_else(String::new, |t| format!("Authorization: Bearer {t}\r\n"));
    let body = json.to_string();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{bearer}\r\n{body}",
        body.len()
    );
    tls.write_all(request.as_bytes()).await.unwrap();
    let mut reply = String::new();
    tls.read_to_string(&mut reply).await.unwrap();
    let (head, body) = reply.split_once("\r\n\r\n").unwrap();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, serde_json::from_str(body).unwrap())
}

#[tokio::test]
async fn first_run_tls_admin_info_reset_and_invite() {
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
    std::fs::create_dir_all(&target).unwrap();
    let dir = tempfile::tempdir_in(target).unwrap();
    let data = dir.path();
    let mut server = Server(
        Command::new(env!("CARGO_BIN_EXE_kfrs"))
            .args([
                "serve",
                "--http-port",
                "0",
                "--id-port",
                "0",
                "--nat-port",
                "0",
                "--relay-port",
                "0",
                "--data-dir",
            ])
            .arg(data)
            .env("PUBLIC_HOST", "127.0.0.1")
            .env("KFR_TLS_AUTO", "true")
            .env("KFR_RELAY_MAX_MBPS_PER_SESSION", "75")
            .env("KFR_UDP_RELAY_PORT", "0")
            .env("KFR_ADMIN_PASSWORD", PASSWORD)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    timeout(Duration::from_secs(15), async {
        while !data.join("admin-info.json").is_file() {
            assert!(
                server.0.try_wait().unwrap().is_none(),
                "server exited during initialization"
            );
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let info = cli(data, &["admin", "info"]);
    assert_eq!(info["username"], "admin");
    assert!(
        info["bootstrap_url"]
            .as_str()
            .unwrap()
            .starts_with("https://127.0.0.1:")
    );
    assert!(
        info["initial_credential_hint"]
            .as_str()
            .unwrap()
            .contains("first startup")
    );
    assert!(!info.to_string().contains(PASSWORD));
    assert_eq!(
        std::fs::read_to_string(data.join("id_ed25519.pub")).unwrap(),
        info["public_key"].as_str().unwrap()
    );
    #[cfg(unix)]
    for file in [
        "admin-info.json",
        "admin-token",
        "id_ed25519",
        "kfrs-tls.pem",
        "kfrs.sqlite3",
    ] {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(data.join(file))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600,
            "{file}"
        );
    }
    let port = info["ports"]["http"].as_u64().unwrap() as u16;
    let udp_relay = info["ports"]["udp_relay"].as_u64().unwrap() as u16;
    assert_ne!(udp_relay, 0);
    assert_eq!(info["udp_relay_addr"], format!("127.0.0.1:{udp_relay}"));
    let ws_url = format!("wss://127.0.0.1:{port}/api/v1/signal/ws");
    assert_eq!(info["signal_ws_url"], ws_url);
    let reply = timeout(Duration::from_secs(5), async {
        let mut tcp = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        tcp.write_all(b"GET /admin HTTP/1.1\r\nHost: example.test\r\n\r\n")
            .await
            .unwrap();
        let mut reply = String::new();
        tcp.read_to_string(&mut reply).await.unwrap();
        reply
    })
    .await
    .unwrap();
    assert!(reply.starts_with("HTTP/1.1 400 Bad Request\r\n"));
    assert!(
        reply
            .to_ascii_lowercase()
            .contains("content-type: text/html; charset=utf-8")
    );
    assert!(reply.contains("https://"));
    let login_route = "/api/v1/auth/login";
    let old = json!({"username":"admin","password":PASSWORD});
    let (status, session) = timeout(
        Duration::from_secs(10),
        https(data, port, "POST", login_route, None, old.clone()),
    )
    .await
    .unwrap();
    assert_eq!(status, 200);
    let token = session["token"].as_str().unwrap();
    timeout(Duration::from_secs(2), async {
        let (mut ws, response) = client_async(
            format!("{ws_url}?token={token}"),
            tls_stream(data, port).await,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), 101);
        ws.send(Message::Text(r#"{"type":"ping"}"#.into()))
            .await
            .unwrap();
        let reply = ws.next().await.unwrap().unwrap();
        let pong: Value = serde_json::from_str(reply.to_text().unwrap()).unwrap();
        assert_eq!(pong["type"], "pong");
        ws.close(None).await.unwrap();
    })
    .await
    .unwrap();
    let (status, settings) = https(
        data,
        port,
        "GET",
        "/api/v1/admin/settings",
        Some(token),
        Value::Null,
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(settings["relay_max_mbps_per_session"], 75);
    let reset = cli(data, &["admin", "reset-password"]);
    let fresh = reset["password"].as_str().unwrap();
    assert!(fresh.len() >= 24);
    assert!(!cli(data, &["admin", "info"]).to_string().contains(fresh));
    assert_eq!(
        https(
            data,
            port,
            "GET",
            "/api/v1/admin/overview",
            Some(token),
            Value::Null
        )
        .await
        .0,
        401
    );
    assert_eq!(
        https(data, port, "POST", login_route, None, old).await.0,
        401
    );
    assert_eq!(
        https(
            data,
            port,
            "POST",
            login_route,
            None,
            json!({"username":"admin","password":fresh})
        )
        .await
        .0,
        200
    );
    let invite = cli(
        data,
        &["invite", "create", "--uses", "2", "--ttl-hours", "5"],
    );
    assert_eq!(invite["remaining_uses"], 2);
    assert_eq!(
        https(
            data,
            port,
            "POST",
            "/api/v1/auth/register",
            None,
            json!({
                "username":"invite-user","password":"TEST_PASSWORD_new","invite_code":invite["code"]
            })
        )
        .await
        .0,
        201
    );

    server.0.kill().unwrap();
    server.0.wait().unwrap();
    let mut stdout = String::new();
    server
        .0
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut stdout)
        .unwrap();
    assert!(stdout.contains(&format!("Initial Password {PASSWORD}")));
    assert!(stdout.contains("Admin Username"));
    assert!(stdout.contains("Public Key"));
}
