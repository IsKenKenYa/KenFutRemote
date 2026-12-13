use std::{error::Error, net::IpAddr, time::Duration};

use reqwest::{
    StatusCode, Url,
    blocking::{Client, RequestBuilder, Response},
    redirect::Policy,
};
use serde_json::Value;

use super::{RESPONSE_ERROR, requires_totp};
use crate::config::ServerConfig;

pub(super) const TIMEOUT: Duration = Duration::from_secs(8);
pub(super) fn is_ip_https_server(server: &Url) -> bool {
    server.scheme() == "https"
        && server
            .host_str()
            .is_some_and(|host| host.trim_matches(['[', ']']).parse::<IpAddr>().is_ok())
}

pub(super) fn http_client_for(server: &Url) -> Result<Client, String> {
    let mut builder = Client::builder()
        .use_rustls_tls()
        .redirect(Policy::none())
        .timeout(TIMEOUT);
    if is_ip_https_server(server) {
        // 纯 IP 自建服务器使用 kfrs --tls-auto 自签证书，域名仍严格校验系统信任链。
        builder = builder.danger_accept_invalid_certs(true);
    }
    builder.build().map_err(transport_error)
}

pub(super) fn async_http_client_for(server: &Url) -> Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder()
        .use_rustls_tls()
        .redirect(Policy::none())
        .timeout(TIMEOUT);
    if is_ip_https_server(server) {
        builder = builder.danger_accept_invalid_certs(true);
    }
    builder.build().map_err(transport_error)
}

pub(super) fn server_url() -> Result<Url, &'static str> {
    parse_server(&ServerConfig::get().api_server)
}

pub(super) fn parse_server(server: &str) -> Result<Url, &'static str> {
    let server = Url::parse(server).map_err(|_| "Configure a RustDesk API server")?;
    if !matches!(server.scheme(), "http" | "https")
        || !server.has_host()
        || !server.username().is_empty()
        || server.password().is_some()
        || server.query().is_some()
        || server.fragment().is_some()
    {
        return Err("Invalid RustDesk API server URL");
    }
    Ok(server)
}

pub(super) fn endpoint(server: &Url, path: &str) -> Url {
    let mut url = server.clone();
    url.set_path(&format!("{}{path}", server.path().trim_end_matches('/')));
    url
}

pub(super) fn json_response(request: RequestBuilder, secrets: &[&str]) -> Result<Value, String> {
    json_response_with_status(request, secrets).map(|(_, body)| body)
}

pub(super) fn json_response_with_status(
    request: RequestBuilder,
    secrets: &[&str],
) -> Result<(StatusCode, Value), String> {
    let response = request.send().map_err(transport_error)?;
    Ok((response.status(), decode(response, secrets)?))
}

pub(super) fn decode(response: Response, secrets: &[&str]) -> Result<Value, String> {
    let status = response.status();
    let bytes = response.bytes().map_err(transport_error)?;
    let body = match serde_json::from_slice::<Value>(&bytes) {
        Ok(body) => body,
        Err(_) => return Err(format!("RustDesk API HTTP {status}: {RESPONSE_ERROR}")),
    };
    if status.is_success() && body["error"].is_null() && body["ok"] != false {
        Ok(body)
    } else {
        Err(response_error(status, &body, secrets))
    }
}

pub(super) fn response_error(status: StatusCode, body: &Value, secrets: &[&str]) -> String {
    let mut error = format!("RustDesk API HTTP {status}");
    let detail = [
        &body["message"],
        &body["msg"],
        &body["error"]["message"],
        &body["error"],
    ]
    .into_iter()
    .find_map(|field| {
        field
            .as_str()
            .map(str::trim)
            .filter(|text| !text.is_empty())
    });
    if let Some(detail) = detail {
        let mut detail = detail.to_owned();
        for secret in secrets
            .iter()
            .copied()
            .chain(
                [
                    "password",
                    "access_token",
                    "token",
                    "secret",
                    "refresh_token",
                ]
                .into_iter()
                .filter_map(|key| body[key].as_str()),
            )
            .filter(|secret| !secret.is_empty())
        {
            detail = detail.replace(secret, "[redacted]");
        }
        let detail: String = detail
            .chars()
            .filter(|ch| !ch.is_control())
            .take(512)
            .collect();
        error.push_str(": ");
        error.push_str(&detail);
    } else if requires_totp(body) {
        error.push_str(": Two-factor authentication (TOTP) required");
    } else if status.is_success() {
        error.push_str(": The server response did not contain a successful result");
    }
    error
}

pub(super) fn transport_error(error: reqwest::Error) -> String {
    let error = error.without_url();
    let mut message = if error.is_timeout() {
        "RustDesk API request timed out".to_owned()
    } else {
        format!("RustDesk API: {error}")
    };
    let mut cause = error.source();
    while let Some(error) = cause {
        let detail = error.to_string();
        if !message.ends_with(&detail) {
            message.push_str(": ");
            message.push_str(&detail);
        }
        cause = error.source();
    }
    message
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        thread,
    };

    #[test]
    fn api_preserves_http_status_and_messages_without_credentials() {
        for field in ["error", "message", "msg"] {
            let body = json!({(field): "Wrong password TEST_PASSWORD; token TEST_TOKEN", "token": "TEST_TOKEN"});
            let error = response_error(StatusCode::UNAUTHORIZED, &body, &["TEST_PASSWORD"]);
            assert!(error.contains("401"));
            assert!(error.contains("Wrong password"));
            assert!(!error.contains("TEST_PASSWORD") && !error.contains("TEST_TOKEN"));
        }
        assert!(
            response_error(StatusCode::FORBIDDEN, &json!({"totp_required": true}), &[])
                .contains("TOTP")
        );
    }

    #[test]
    fn non_json_http_error_keeps_the_status() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut client, _) = listener.accept().unwrap();
            let mut request = [0; 1024];
            assert!(client.read(&mut request).unwrap() > 0);
            client.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 4\r\nConnection: close\r\n\r\noops").unwrap();
        });
        let client = Client::builder()
            .no_proxy()
            .timeout(TIMEOUT)
            .build()
            .unwrap();
        let response = json_response(client.get(format!("http://{address}/")), &[]);
        server.join().unwrap();
        assert!(response.unwrap_err().contains("503 Service Unavailable"));
    }

    #[test]
    fn transport_causes_are_reported_without_request_urls() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let client = Client::builder()
            .no_proxy()
            .timeout(TIMEOUT)
            .build()
            .unwrap();
        let error = json_response(
            client.get(format!("http://{address}/?token=TEST_TOKEN")),
            &[],
        )
        .unwrap_err();
        assert!(error.to_ascii_lowercase().contains("refused"), "{error}");
        assert!(!error.contains("TEST_TOKEN"));
    }

    #[test]
    fn request_timeout_has_an_actionable_error() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (finished, done) = std::sync::mpsc::channel();
        let server = thread::spawn(move || {
            let (_connection, _) = listener.accept().unwrap();
            done.recv_timeout(TIMEOUT).unwrap();
        });
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(200))
            .build()
            .unwrap();
        let error = json_response(client.get(format!("http://{address}/")), &[]).unwrap_err();
        finished.send(()).unwrap();
        server.join().unwrap();
        assert!(error.contains("timed out"), "{error}");
    }
}
