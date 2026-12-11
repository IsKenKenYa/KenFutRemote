use std::{fs, path::Path, sync::Arc, time::Duration};

use anyhow::{Context, Result};
use axum::Router;
use hyper::server::conn::http1;
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    service::TowerToHyperService,
};
use rcgen::{CertificateParams, KeyPair, PKCS_ECDSA_P256_SHA256};
use rustls::{
    ServerConfig,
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

use crate::identity::publish_once;

const TLS_TIMEOUT: Duration = Duration::from_secs(5);
const ACCEPT_BACKOFF: Duration = Duration::from_secs(1);
const CONNECTION_LIMIT: usize = 128;

pub fn load(dir: &Path, host: &str) -> Result<Arc<ServerConfig>> {
    let bundle = dir.join("kfrs-tls.pem");
    let host = host.trim_matches(['[', ']']);
    if !bundle.try_exists()? {
        let mut names = vec![host.to_owned()];
        if host != "localhost" {
            names.push("localhost".to_owned());
        }
        let params = CertificateParams::new(names)?;
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?;
        let pem = params.self_signed(&key)?.pem() + &key.serialize_pem();
        publish_once(&bundle, pem.as_bytes())?;
    }
    let pem = fs::read(&bundle)?;
    let cert = CertificateDer::from_pem_slice(&pem)?;
    rustls::client::verify_server_name(
        &ParsedCertificate::try_from(&cert)?,
        &ServerName::try_from(host)?,
    )
    .context("stored TLS certificate does not cover --public-host")?;
    let key = PrivateKeyDer::from_pem_slice(&pem)?;
    let mut config = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)?;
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
                    let stream = timeout(TLS_TIMEOUT, acceptor.accept(socket)).await;
                    let result = async {
                        http1::Builder::new().timer(TokioTimer::new()).header_read_timeout(TLS_TIMEOUT)
                            .serve_connection(TokioIo::new(stream??), service).await?;
                        Ok::<_, anyhow::Error>(())
                    }.await;
                    if let Err(error) = result { tracing::trace!(%error, "HTTPS connection ended"); }
                });
            }
        }
    }
}
