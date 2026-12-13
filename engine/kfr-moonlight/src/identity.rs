use std::{
    fs,
    io::{self, Write},
    path::Path,
};

use openssl::{
    asn1::Asn1Time,
    bn::{BigNum, MsbOption},
    hash::MessageDigest,
    pkey::PKey,
    rsa::Rsa,
    x509::{X509, X509NameBuilder},
};
use serde::{Deserialize, Serialize};

use crate::{Error, Result};

#[derive(Deserialize, Serialize)]
struct Credentials {
    unique_id: String,
    certificate: String,
    private_key: String,
}

pub struct ClientIdentity {
    credentials: Credentials,
    pub(crate) host_certificate: Option<HostCertificate>,
}

pub struct HostCertificate(Vec<u8>);

impl HostCertificate {
    pub(crate) fn from_pem(pem: &[u8]) -> Result<Self> {
        Ok(Self(X509::from_pem(pem)?.to_pem()?))
    }

    pub fn load(path: &Path) -> Result<Self> {
        Self::from_pem(&fs::read(path)?)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let parent = path
            .parent()
            .ok_or(Error::Protocol("Missing certificate directory"))?;
        let mut file = private_file(parent)?;
        file.write_all(&self.0)?;
        file.as_file().sync_all()?;
        file.persist(path).map_err(|error| error.error)?;
        Ok(())
    }

    pub(crate) fn pem(&self) -> &[u8] {
        &self.0
    }
}

impl ClientIdentity {
    pub fn load_or_create(config_dir: &Path) -> Result<Self> {
        let directory = config_dir.join("moonlight");
        let path = directory.join("client-identity.json");
        match fs::read(&path) {
            Ok(bytes) => Self::load(&bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let credentials = generate()?;
                fs::create_dir_all(&directory)?;
                let mut file = private_file(&directory)?;
                serde_json::to_writer(&mut file, &credentials).map_err(|_| {
                    Error::Protocol("Could not serialize Moonlight client identity")
                })?;
                file.as_file().sync_all()?;
                match file.persist_noclobber(&path) {
                    Ok(_) => Ok(Self {
                        credentials,
                        host_certificate: None,
                    }),
                    Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                        Self::load(&fs::read(path)?)
                    }
                    Err(error) => Err(error.error.into()),
                }
            }
            Err(error) => Err(error.into()),
        }
    }

    pub fn unique_id(&self) -> &str {
        &self.credentials.unique_id
    }
    pub fn certificate_pem(&self) -> &str {
        &self.credentials.certificate
    }
    pub(crate) fn private_key_pem(&self) -> &str {
        &self.credentials.private_key
    }

    pub fn with_host_certificate(mut self, certificate: HostCertificate) -> Self {
        self.host_certificate = Some(certificate);
        self
    }

    fn load(bytes: &[u8]) -> Result<Self> {
        let credentials: Credentials = serde_json::from_slice(bytes)
            .map_err(|_| Error::Protocol("Invalid Moonlight client identity"))?;
        let id = &credentials.unique_id;
        let cert = X509::from_pem(credentials.certificate.as_bytes())?;
        let key = PKey::private_key_from_pem(credentials.private_key.as_bytes())?;
        if id.len() != 16
            || !id.bytes().all(|byte| byte.is_ascii_hexdigit())
            || key.rsa()?.size() != 256
            || !cert.public_key()?.public_eq(&key)
        {
            return Err(Error::Protocol("Invalid Moonlight client credentials"));
        }
        Ok(Self {
            credentials,
            host_certificate: None,
        })
    }
}

fn private_file(directory: &Path) -> io::Result<tempfile::NamedTempFile> {
    // NamedTempFile 在 Unix 上以 0600 创建文件。
    tempfile::Builder::new()
        .prefix("moonlight-")
        .tempfile_in(directory)
}

fn generate() -> Result<Credentials> {
    let key = PKey::from_rsa(Rsa::generate(2048)?)?;
    let mut name = X509NameBuilder::new()?;
    name.append_entry_by_text("CN", "KenFutRemote")?;
    let name = name.build();
    let mut serial = BigNum::new()?;
    serial.rand(128, MsbOption::ONE, false)?;
    let serial = serial.to_asn1_integer()?;
    let start = Asn1Time::days_from_now(0)?;
    let end = Asn1Time::days_from_now(3650)?;
    let mut cert = X509::builder()?;
    cert.set_version(2)?;
    cert.set_serial_number(&serial)?;
    cert.set_subject_name(&name)?;
    cert.set_issuer_name(&name)?;
    cert.set_not_before(&start)?;
    cert.set_not_after(&end)?;
    cert.set_pubkey(&key)?;
    cert.sign(&key, MessageDigest::sha256())?;
    let mut id = [0; 8];
    openssl::rand::rand_bytes(&mut id)?;
    let pem = |bytes| String::from_utf8(bytes).map_err(|_| Error::Protocol("Invalid OpenSSL PEM"));
    Ok(Credentials {
        unique_id: hex::encode_upper(id),
        certificate: pem(cert.build().to_pem()?)?,
        private_key: pem(key.private_key_to_pem_pkcs8()?)?,
    })
}
