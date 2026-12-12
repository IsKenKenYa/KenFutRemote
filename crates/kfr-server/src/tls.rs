use std::{convert::Infallible, fs, path::Path, sync::Arc, time::Duration};

use anyhow::{Context, Result};
use axum::{
    Router,
    http::StatusCode,
    response::{Html, IntoResponse},
};
use hyper::{server::conn::http1, service::service_fn};
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    service::TowerToHyperService,
};
use rcgen::{CertificateParams, KeyPair, PKCS_ECDSA_P256_SHA256};
use rustls::{
    CertificateError, Error as TlsError, ServerConfig,
    pki_types::{CertificateDer, PrivateKeyDer, ServerName, pem::PemObject},
    server::ParsedCertificate,
};
use tokio::{
    net::TcpListener,
    sync::Semaphore,
    task::JoinSet,
    time::{sleep, timeout},
};
use tokio_rustls::TlsAcceptor;

use crate::identity::{publish_once, replace_private_file};

const TLS_TIMEOUT: Duration = Duration::from_secs(5);
const ACCEPT_BACKOFF: Duration = Duration::from_secs(1);
const CONNECTION_LIMIT: usize = 128;
const HTTP_METHOD_PREFIXES: [&[u8; 4]; 7] = [
    b"GET ", b"POST", b"HEAD", b"PUT ", b"DELE", b"OPTI", b"PATC",
];
const HTTPS_GUIDANCE: &str = "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><title>HTTPS required</title><h1>HTTPS required</h1><p>Use <code>https://</code> instead of <code>http://</code> in the address bar.</p></html>";

pub fn load(dir: &Path, host: &str) -> Result<Arc<ServerConfig>> {
    let bundle = dir.join("kfrs-tls.pem");
    let host = host.trim_matches(['[', ']']);
    let server_name = ServerName::try_from(host)?;
    if !bundle.try_exists()? {
        publish_once(&bundle, self_signed_pem(host)?.as_bytes())?;
    }
    let pem = fs::read(&bundle)?;
    let cert = CertificateDer::from_pem_slice(&pem)?;
    let key = PrivateKeyDer::from_pem_slice(&pem)?;
    let name_check =
        rustls::client::verify_server_name(&ParsedCertificate::try_from(&cert)?, &server_name);
    let config = server_config(vec![cert], key)?;
    match name_check {
        Ok(()) => Ok(config),
        Err(TlsError::InvalidCertificate(
            CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. },
        )) => {
            tracing::warn!("Reissuing self-signed TLS certificate for changed --public-host");
            let pem = self_signed_pem(host)?;
            let config = server_config(
                vec![CertificateDer::from_pem_slice(pem.as_bytes())?],
                PrivateKeyDer::from_pem_slice(pem.as_bytes())?,
            )?;
            replace_private_file(&bundle, pem.as_bytes())?;
            Ok(config)
        }
        Err(error) => Err(error).context("checking the stored TLS certificate name"),
    }
}

pub fn load_custom(cert_path: &Path, key_path: &Path) -> Result<Arc<ServerConfig>> {
    let certs = CertificateDer::pem_file_iter(cert_path)
        .and_then(|entries| entries.collect::<Result<Vec<_>, _>>())
        .with_context(|| format!("reading TLS certificate chain from {}", cert_path.display()))?;
    let key = PrivateKeyDer::from_pem_file(key_path)
        .with_context(|| format!("reading TLS private key from {}", key_path.display()))?;
    server_config(certs, key).context("configuring custom TLS certificate and key")
}

fn self_signed_pem(host: &str) -> Result<String> {
    let mut names = vec![host.to_owned()];
    if host != "localhost" {
        names.push("localhost".to_owned());
    }
    let params = CertificateParams::new(names)?;
    let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?;
    Ok(params.self_signed(&key)?.pem() + &key.serialize_pem())
}

fn server_config(
    certs: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
) -> Result<Arc<ServerConfig>> {
    let mut config = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certs, key)?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

pub async fn serve(listener: TcpListener, config: Arc<ServerConfig>, router: Router) -> Result<()> {
    let acceptor = TlsAcceptor::from(config);
    let connections = Arc::new(Semaphore::new(CONNECTION_LIMIT));
    let mut tasks = JoinSet::new();
    loop {
        tokio::select! {
            Some(result) = tasks.join_next() => { result?; }
            accepted = listener.accept() => {
                let socket = match accepted {
                    Ok((socket, _)) => socket,
                    Err(error) => {
                        tracing::warn!(%error, "HTTPS accept failed");
                        sleep(ACCEPT_BACKOFF).await;
                        continue;
                    }
                };
                let Ok(permit) = connections.clone().try_acquire_owned() else { continue };
                let acceptor = acceptor.clone();
                let service = TowerToHyperService::new(router.clone());
                tasks.spawn(async move {
                    let _permit = permit;
                    let result = async {
                        let mut prefix = [0; 4];
                        let len = timeout(TLS_TIMEOUT, socket.peek(&mut prefix)).await??;
                        if len == 0 {
                            return Ok(());
                        }
                        let mut http = http1::Builder::new();
                        http.timer(TokioTimer::new()).header_read_timeout(TLS_TIMEOUT);
                        if prefix[0] != 0x16 && HTTP_METHOD_PREFIXES.iter().any(|method| method.starts_with(&prefix[..len])) {
                            // 使用 HTTP 解析器读完请求头，再发送带关闭标记的说明页面。
                            let guidance = service_fn(|_| async {
                                Ok::<_, Infallible>((StatusCode::BAD_REQUEST, Html(HTTPS_GUIDANCE)).into_response())
                            });
                            http.keep_alive(false).serve_connection(TokioIo::new(socket), guidance).await?;
                            return Ok(());
                        }
                        socket.set_nodelay(true)?;
                        let stream = timeout(TLS_TIMEOUT, acceptor.accept(socket)).await??;
                        http.serve_connection(TokioIo::new(stream), service).with_upgrades().await?;
                        Ok::<_, anyhow::Error>(())
                    }.await;
                    if let Err(error) = result { tracing::trace!(%error, "HTTPS connection ended"); }
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn directory() -> tempfile::TempDir {
        let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
        fs::create_dir_all(&target).unwrap();
        tempfile::tempdir_in(target).unwrap()
    }

    #[test]
    fn loads_custom_pem_certificate_and_key() {
        let dir = directory();
        let cert = dir.path().join("cert.pem");
        let key = dir.path().join("key.pem");
        let generated = rcgen::generate_simple_self_signed(vec!["example.test".into()]).unwrap();
        fs::write(&cert, generated.cert.pem()).unwrap();
        fs::write(&key, generated.key_pair.serialize_pem()).unwrap();
        assert_eq!(
            load_custom(&cert, &key).unwrap().alpn_protocols,
            [b"http/1.1"]
        );
    }

    #[test]
    fn reissues_auto_certificate_when_public_host_changes() {
        let dir = directory();
        let bundle = dir.path().join("kfrs-tls.pem");
        load(dir.path(), "example.test").unwrap();
        let initial = fs::read(&bundle).unwrap();
        load(dir.path(), "new.example.test").unwrap();
        let replacement = fs::read(&bundle).unwrap();
        assert_ne!(replacement, initial);
        let certificate = CertificateDer::from_pem_slice(&replacement).unwrap();
        rustls::client::verify_server_name(
            &ParsedCertificate::try_from(&certificate).unwrap(),
            &ServerName::try_from("new.example.test").unwrap(),
        )
        .unwrap();
        load(dir.path(), "new.example.test").unwrap();
        assert_eq!(fs::read(&bundle).unwrap(), replacement);
    }
}
