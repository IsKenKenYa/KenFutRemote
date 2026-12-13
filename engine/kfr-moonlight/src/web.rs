use std::{
    ffi::{CStr, CString, c_char, c_void},
    future::Future,
    ptr::{self, NonNull},
    time::Duration,
};

use crate::{ClientIdentity, Error, HostCertificate, Result};
use reqwest::{Certificate, Client, Identity, Response, Url, redirect::Policy};

mod launch;
#[cfg(test)]
pub(crate) use launch::ServerInfo;
pub use launch::{LaunchResult, launch_desktop};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const START_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_RESPONSE: usize = 1024 * 1024;

/// C 库负责 PIN 派生、挑战签名及验证。调用方负责把 PIN 交给同一台已授权的主机。
pub async fn pair_with_host<F, Fut>(
    host: &str,
    http_port: u16,
    https_port: u16,
    client_name: &str,
    identity: &ClientIdentity,
    on_pin_ready: F,
) -> Result<HostCertificate>
where
    F: FnOnce(String) -> Fut,
    Fut: Future<Output = std::result::Result<(), String>>,
{
    let http = base_url("http", host, http_port)?;
    let https = base_url("https", host, https_port)?;
    let pin = pairing_pin()?;
    let mut context = Pairing::new(identity, client_name, &pin)?;
    let client = client()?;
    let mut submit_pin = Some(on_pin_ready);
    let mut pinned = None;
    let mut body = None;
    let mut transport_error = None;
    loop {
        let step = match context.next(body.as_deref()) {
            Ok(step) => step,
            Err(error) => return Err(transport_error.unwrap_or(error)),
        };
        let Some(request) = step else {
            return pinned.ok_or(Error::Protocol("Pairing did not verify a host certificate"));
        };
        let request = match request.into_http(&http, &https) {
            Ok(value) => value,
            Err(error) => {
                transport_error = Some(error);
                body = None;
                continue;
            }
        };
        let result = if let Some(cert) = request.certificate {
            let result = match tls_client(identity, &cert) {
                Ok(client) => {
                    request_body(client.get(request.url).timeout(request.timeout).send()).await
                }
                Err(error) => Err(error),
            };
            pinned = Some(cert);
            result
        } else {
            let get = request_body(client.get(request.url).timeout(request.timeout).send());
            if request.waits_for_pin
                && let Some(submit) = submit_pin.take()
            {
                tokio::try_join!(get, async { submit(pin.clone()).await.map_err(Error::Pin) })
                    .map(|(body, ())| body)
            } else {
                get.await
            }
        };
        match result {
            Ok(response) => body = Some(response),
            Err(error) => {
                if request.cleanup {
                    return Err(transport_error.unwrap_or(error));
                }
                transport_error = Some(error);
                body = None;
            }
        }
        if request.cleanup
            && let Some(error) = transport_error.take()
        {
            return Err(error);
        }
    }
}

fn base_url(scheme: &str, host: &str, port: u16) -> Result<Url> {
    let mut url = Url::parse(&format!("{scheme}://127.0.0.1/"))
        .map_err(|_| Error::Protocol("Invalid GameStream scheme"))?;
    url.set_host(Some(host))
        .map_err(|_| Error::Protocol("Invalid GameStream host"))?;
    url.set_port(Some(port))
        .map_err(|_| Error::Protocol("Invalid GameStream port"))?;
    Ok(url)
}

fn client_builder() -> reqwest::ClientBuilder {
    Client::builder()
        .use_rustls_tls()
        .no_proxy()
        .redirect(Policy::none())
        .timeout(REQUEST_TIMEOUT)
}

fn client() -> Result<Client> {
    client_builder().build().map_err(Error::http)
}

fn tls_client(identity: &ClientIdentity, cert: &HostCertificate) -> Result<Client> {
    let pem = format!(
        "{}{}",
        identity.certificate_pem(),
        identity.private_key_pem()
    );
    // 自签证书由配对挑战验证。Mesh 转发时地址和证书名称不一致。
    client_builder()
        .tls_built_in_root_certs(false)
        .danger_accept_invalid_hostnames(true)
        .add_root_certificate(Certificate::from_pem(cert.pem()).map_err(Error::http)?)
        .identity(Identity::from_pem(pem.as_bytes()).map_err(Error::http)?)
        .build()
        .map_err(Error::http)
}

async fn request_body(request: impl Future<Output = reqwest::Result<Response>>) -> Result<Vec<u8>> {
    let mut response = request
        .await
        .and_then(Response::error_for_status)
        .map_err(Error::http)?;
    if !response.status().is_success() {
        return Err(Error::Protocol("Unexpected GameStream HTTP status"));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(Error::http)? {
        if body.len() + chunk.len() > MAX_RESPONSE {
            return Err(Error::Protocol("GameStream response is too large"));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

#[repr(C)]
struct PairingConfig {
    pin: *const c_char,
    cert: *const c_char,
    key: *const c_char,
    id: *const c_char,
    name: *const c_char,
    version: *const c_char,
}

#[repr(C)]
struct HttpRequest {
    path: *const c_char,
    query: *const c_char,
    tls: bool,
    cert: *const c_char,
    timeout_ms: u32,
    content_type: *const c_char,
    post_body: *const u8,
    post_length: usize,
}

unsafe extern "C" {
    fn LiGeneratePairingPin() -> *mut c_char;
    fn LiFreePairingPin(pin: *mut c_char);
    fn LiAllocatePairingContext(config: *const PairingConfig) -> *mut c_void;
    fn LiFreePairingContext(context: *mut c_void);
    fn LiNextPairingStep(
        context: *mut c_void,
        request: *mut *mut HttpRequest,
        body: *const u8,
        size: usize,
    ) -> i32;
    fn LiFreeHttpRequestData(request: *mut HttpRequest);
}

fn pairing_pin() -> Result<String> {
    let pin = NonNull::new(unsafe { LiGeneratePairingPin() })
        .ok_or(Error::Protocol("Could not generate Moonlight PIN"))?;
    let text = unsafe { CStr::from_ptr(pin.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    unsafe { LiFreePairingPin(pin.as_ptr()) };
    Ok(text)
}

struct Pairing(NonNull<c_void>);
// 每个 C 配对上下文独立持有自己的状态，所有调用都需要独占借用。
unsafe impl Send for Pairing {}

impl Pairing {
    fn new(identity: &ClientIdentity, name: &str, pin: &str) -> Result<Self> {
        let name = url_safe_name(name)?;
        let cstr = |value: &str| {
            CString::new(value).map_err(|_| Error::Protocol("Invalid Moonlight pairing text"))
        };
        let pin = cstr(pin)?;
        let cert = cstr(identity.certificate_pem())?;
        let key = cstr(identity.private_key_pem())?;
        let id = cstr(identity.unique_id())?;
        let name = cstr(&name)?;
        let config = PairingConfig {
            pin: pin.as_ptr(),
            cert: cert.as_ptr(),
            key: key.as_ptr(),
            id: id.as_ptr(),
            name: name.as_ptr(),
            version: ptr::null(),
        };
        NonNull::new(unsafe { LiAllocatePairingContext(&config) })
            .map(Self)
            .ok_or(Error::Protocol(
                "Could not allocate Moonlight pairing context",
            ))
    }

    fn next(&mut self, body: Option<&[u8]>) -> Result<Option<NativeRequest>> {
        let (bytes, size) = body.map_or((ptr::null(), 0), |body| (body.as_ptr(), body.len()));
        let mut request = ptr::null_mut();
        match unsafe { LiNextPairingStep(self.0.as_ptr(), &mut request, bytes, size) } {
            0 => Ok(None),
            1 => NonNull::new(request)
                .map(|request| Some(NativeRequest(request)))
                .ok_or(Error::Protocol(
                    "Moonlight pairing omitted the HTTP request",
                )),
            code => Err(Error::Native("pairing", code)),
        }
    }
}

impl Drop for Pairing {
    fn drop(&mut self) {
        unsafe { LiFreePairingContext(self.0.as_ptr()) }
    }
}

fn url_safe_name(name: &str) -> Result<String> {
    if name.trim().is_empty() || name.chars().count() > 64 {
        return Err(Error::Protocol(
            "Moonlight client name must contain 1 to 64 characters",
        ));
    }
    let mut url = base_url("http", "127.0.0.1", 1)?;
    url.query_pairs_mut().append_key_only(name);
    Ok(url.query().unwrap_or_default().to_owned())
}

struct NativeRequest(NonNull<HttpRequest>);

struct PairRequest {
    url: Url,
    certificate: Option<HostCertificate>,
    timeout: Duration,
    waits_for_pin: bool,
    cleanup: bool,
}

impl NativeRequest {
    fn into_http(self, http: &Url, https: &Url) -> Result<PairRequest> {
        let request = unsafe { self.0.as_ref() };
        if !request.post_body.is_null() {
            return Err(Error::Protocol("Unexpected Moonlight pairing method"));
        }
        let path = unsafe { CStr::from_ptr(request.path) }
            .to_str()
            .map_err(|_| Error::Protocol("Invalid pairing path"))?;
        let mut url = if request.tls {
            https.clone()
        } else {
            http.clone()
        };
        url.set_path(path);
        if !request.query.is_null() {
            let query = unsafe { CStr::from_ptr(request.query) }
                .to_str()
                .map_err(|_| Error::Protocol("Invalid pairing query"))?;
            url.set_query(Some(query));
        }
        let certificate = if request.tls {
            if request.cert.is_null() {
                return Err(Error::Protocol("Missing TLS pairing certificate"));
            }
            Some(HostCertificate::from_pem(
                unsafe { CStr::from_ptr(request.cert) }.to_bytes(),
            )?)
        } else {
            None
        };
        let waits_for_pin = request.timeout_ms == 0;
        let timeout = if waits_for_pin {
            START_TIMEOUT
        } else {
            Duration::from_millis(u64::from(request.timeout_ms))
        };
        Ok(PairRequest {
            url,
            certificate,
            timeout,
            waits_for_pin,
            cleanup: path == "/unpair",
        })
    }
}

impl Drop for NativeRequest {
    fn drop(&mut self) {
        unsafe { LiFreeHttpRequestData(self.0.as_ptr()) }
    }
}
