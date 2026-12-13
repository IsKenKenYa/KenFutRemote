use std::{fs, net::Ipv4Addr, path::Path, time::Duration};

use hbb_common::tokio::net::TcpStream;
use quick_xml::{Reader, events::Event, name::QName};
use reqwest::{Certificate, Client, ClientBuilder, RequestBuilder, Response, StatusCode, header, redirect::Policy};
use serde::Deserialize;
use serde_json::json;

use super::{ADMIN_PORT, HTTP_PORT};

const ADMIN_TIMEOUT: Duration = Duration::from_secs(5);
const PROBE_TIMEOUT: Duration = Duration::from_secs(1);
pub(crate) const PIN_REJECTED: &str = "Apollo rejected the pairing PIN";

pub async fn submit_local_pin(
    admin_port: u16,
    basic_user: &str,
    basic_pass: &str,
    pin: &str,
    client_name: &str,
) -> Result<(), String> {
    submit(
        admin_client().danger_accept_invalid_certs(true),
        admin_port,
        basic_user,
        basic_pass,
        pin,
        client_name,
    )
    .await
}

pub(super) fn managed_client(cert: &Path) -> Result<ClientBuilder, String> {
    let pem = fs::read(cert).map_err(|_| "Managed Apollo host certificate is unavailable")?;
    let certificate =
        Certificate::from_pem(&pem).map_err(|_| "Invalid managed Apollo certificate")?;
    // Apollo 自签证书使用主机名称。只信任托管目录内的证书，并固定访问回环地址。
    Ok(admin_client()
        .tls_built_in_root_certs(false)
        .danger_accept_invalid_hostnames(true)
        .add_root_certificate(certificate))
}

fn admin_client() -> ClientBuilder {
    Client::builder()
        .use_rustls_tls()
        .no_proxy()
        .redirect(Policy::none())
        .timeout(ADMIN_TIMEOUT)
}

pub(super) async fn submit(
    client: ClientBuilder,
    admin_port: u16,
    basic_user: &str,
    basic_pass: &str,
    pin: &str,
    client_name: &str,
) -> Result<(), String> {
    validate_pair(pin, client_name)?;
    let client = client
        .build()
        .map_err(|_| "Could not create Apollo admin client")?;
    let base = format!("https://127.0.0.1:{admin_port}/api");
    let submit_pin = || client.post(format!("{base}/pin")).json(&json!({"pin": pin, "name": client_name}));
    let mut response = send(submit_pin().basic_auth(basic_user, Some(basic_pass))).await?;
    if response.status() == StatusCode::UNAUTHORIZED {
        let login = send(client.post(format!("{base}/login"))
            .json(&json!({"username": basic_user, "password": basic_pass}))).await?;
        if !login.status().is_success() {
            return Err(format!("Apollo admin login returned HTTP {}", login.status().as_u16()));
        }
        let cookie = login.headers().get_all(header::SET_COOKIE).iter()
            .filter_map(|value| value.to_str().ok())
            .filter_map(|value| value.split(';').next())
            .find(|value| value.starts_with("auth=") && value.len() > "auth=".len())
            .ok_or("Apollo admin login did not return an auth cookie")?;
        response = send(submit_pin().header(header::COOKIE, cookie)).await?;
    }
    if response.status() != StatusCode::OK {
        return Err(format!(
            "Apollo admin returned HTTP {}",
            response.status().as_u16()
        ));
    }
    #[derive(Deserialize)]
    struct PinResult {
        status: bool,
    }
    let result: PinResult = response
        .json()
        .await
        .map_err(|_| "Invalid Apollo admin response")?;
    result
        .status
        .then_some(())
        .ok_or_else(|| PIN_REJECTED.into())
}

async fn send(request: RequestBuilder) -> Result<Response, &'static str> {
    request.send().await.map_err(|error| {
        if error.is_timeout() {
            "Apollo admin request timed out"
        } else {
            "Could not reach Apollo admin on localhost"
        }
    })
}

pub(crate) fn validate_pair(pin: &str, client_name: &str) -> Result<(), String> {
    if pin.len() != 4 || !pin.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("Apollo PIN must be four ASCII digits".into());
    }
    if client_name.trim().is_empty() || client_name.chars().count() > 64 {
        return Err("Apollo client name must contain 1 to 64 characters".into());
    }
    Ok(())
}

pub(crate) async fn probe() -> (bool, bool) {
    let ready = hbb_common::tokio::time::timeout(
        PROBE_TIMEOUT,
        TcpStream::connect((Ipv4Addr::LOCALHOST, ADMIN_PORT)),
    )
    .await
    .is_ok_and(|result| result.is_ok());
    (ready, ready && probe_hdr().await.unwrap_or(false))
}

async fn probe_hdr() -> Option<bool> {
    let response = Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .timeout(PROBE_TIMEOUT)
        .build()
        .ok()?
        .get(format!("http://127.0.0.1:{HTTP_PORT}/serverinfo"))
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .text()
        .await
        .ok()?;
    let mut xml = Reader::from_str(&response);
    let field = QName(b"ServerCodecModeSupport");
    loop {
        match xml.read_event().ok()? {
            Event::Start(tag) if tag.name() == field => {
                let flags = xml.read_text(field).ok()?.parse::<u32>().ok()?;
                // GameStream 的 HEVC Main10 和 AV1 Main10 标记。
                return Some(flags & (0x0200 | 0x0002_0000) != 0);
            }
            Event::Eof => return None,
            _ => {}
        }
    }
}
