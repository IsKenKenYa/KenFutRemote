mod abi;
mod api;
mod files;
mod rpc;
mod session;

use std::{
    ffi::{CStr, CString, c_char},
    io,
    net::SocketAddr,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use hbb_common::tokio::net::{TcpListener, TcpStream};
use rustls::{ServerConfig, crypto::ring::default_provider, pki_types::PrivatePkcs8KeyDer};
use serde_json::Value;
use tokio_rustls::{TlsAcceptor, server::TlsStream};

use crate::{kfr_rd_free_string, kfr_rd_rpc_call};

pub(crate) struct TlsListener(TcpListener, TlsAcceptor);

impl TlsListener {
    pub(crate) fn new(listener: TcpListener) -> Self {
        let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
        Self::with_certificate(listener, cert)
    }

    pub(crate) fn with_certificate(listener: TcpListener, cert: rcgen::CertifiedKey) -> Self {
        let config = ServerConfig::builder_with_provider(Arc::new(default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![cert.cert.der().clone()],
                PrivatePkcs8KeyDer::from(cert.key_pair.serialize_der()).into(),
            )
            .unwrap();
        Self(listener, Arc::new(config).into())
    }
}

impl axum::serve::Listener for TlsListener {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let (tcp, address) = self.0.accept().await.unwrap();
            if let Ok(tls) = self.1.accept(tcp).await {
                return (tls, address);
            }
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.0.local_addr()
    }
}

fn call(method: &str, parameters: Value) -> Value {
    let method = CString::new(method).unwrap();
    let parameters = CString::new(parameters.to_string()).unwrap();
    take_json(unsafe { kfr_rd_rpc_call(method.as_ptr(), parameters.as_ptr()) })
}

fn take_json(pointer: *mut c_char) -> Value {
    assert!(!pointer.is_null());
    unsafe {
        let result = serde_json::from_slice(CStr::from_ptr(pointer).to_bytes());
        kfr_rd_free_string(pointer);
        result.unwrap()
    }
}

fn wait_event(observed: &Mutex<Vec<Value>>, predicate: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        let events = observed.lock().unwrap();
        if let Some(event) = events.iter().find(|event| predicate(event)) {
            return event.clone();
        }
        assert!(
            Instant::now() < deadline,
            "missing event; received {events:?}"
        );
        drop(events);
        thread::sleep(Duration::from_millis(10));
    }
}
