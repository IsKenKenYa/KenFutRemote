use reqwest::{Client, Url};
use serde::Deserialize;

use super::{START_TIMEOUT, base_url, request_body, tls_client};
use crate::{ClientIdentity, Error, Result, StreamConfig, launch_url_query_parameters};

#[derive(Deserialize)]
pub(crate) struct ServerInfo {
    #[serde(rename = "appversion")]
    pub(crate) app_version: String,
    #[serde(default, rename = "GfeVersion")]
    pub(crate) gfe_version: Option<String>,
    #[serde(rename = "ServerCodecModeSupport")]
    pub(crate) codec_support: i32,
    #[serde(rename = "PairStatus")]
    paired: u8,
    #[serde(default, rename = "currentgame")]
    current_game: u32,
}

pub struct LaunchResult {
    pub app_id: u32,
    pub session_url: Url,
    pub(crate) server: ServerInfo,
    pub(crate) config: StreamConfig,
    pub(crate) host: String,
    pub(crate) forward_offset: u16,
}

impl LaunchResult {
    /// 本地端口转发在 RTSP 和协商的 UDP 端口上使用同一偏移量。
    pub fn with_forwarded_ports(mut self, offset: u16) -> Result<Self> {
        if offset == 0 {
            return Ok(self);
        }
        let port = self
            .session_url
            .port()
            .filter(|&port| port != 0)
            .and_then(|port| port.checked_add(offset))
            .ok_or(Error::Protocol("Invalid forwarded RTSP port"))?;
        self.session_url
            .set_host(Some("127.0.0.1"))
            .map_err(|_| Error::Protocol("Invalid forwarded RTSP endpoint"))?;
        self.session_url
            .set_port(Some(port))
            .map_err(|_| Error::Protocol("Invalid forwarded RTSP endpoint"))?;
        self.host = "127.0.0.1".into();
        self.forward_offset = offset;
        Ok(self)
    }
}

pub async fn launch_desktop(
    host: &str,
    https_port: u16,
    identity: &ClientIdentity,
    config: &StreamConfig,
) -> Result<LaunchResult> {
    config.validate()?;
    let cert = identity
        .host_certificate
        .as_ref()
        .ok_or(Error::Protocol("Moonlight host must be paired first"))?;
    let client = tls_client(identity, cert)?;
    let base = base_url("https", host, https_port)?;
    let server: ServerInfo = xml(&get(&client, &base, identity, "/serverinfo").await?)?;
    if server.paired != 1 {
        return Err(Error::Protocol("Moonlight client is no longer paired"));
    }
    #[derive(Deserialize)]
    struct Apps {
        #[serde(default, rename = "App")]
        apps: Vec<App>,
    }
    #[derive(Deserialize)]
    struct App {
        #[serde(rename = "AppTitle")]
        title: String,
        #[serde(rename = "ID")]
        id: u32,
    }
    let apps: Apps = xml(&get(&client, &base, identity, "/applist").await?)?;
    let app_id = apps
        .apps
        .into_iter()
        .find(|app| app.title.trim().eq_ignore_ascii_case("Desktop"))
        .map(|app| app.id)
        .ok_or(Error::Protocol("GameStream app list has no Desktop entry"))?;
    let path = match server.current_game {
        0 => "/launch",
        id if id == app_id => "/resume",
        _ => {
            return Err(Error::Protocol(
                "GameStream host is already running a different app",
            ));
        }
    };
    let mut url = endpoint(&base, identity, path)?;
    let [a, b, c, d, ..] = config.remote_input_aes_iv;
    url.query_pairs_mut()
        .append_pair("appid", &app_id.to_string())
        .append_pair(
            "mode",
            &format!("{}x{}x{}", config.width, config.height, config.fps),
        )
        .append_pair("bitrate", &config.bitrate_kbps.to_string())
        .append_pair("additionalStates", "1")
        .append_pair("sops", "1")
        .append_pair("localAudioPlayMode", "1")
        .append_pair("surroundAudioInfo", "196610") // 立体声的 GameStream 声道掩码。
        .append_pair("remoteControllersBitmap", "0")
        .append_pair("gcmap", "0")
        .append_pair("gcpersist", "0")
        .append_pair("rikey", &hex::encode(config.remote_input_aes_key))
        .append_pair("rikeyid", &i32::from_be_bytes([a, b, c, d]).to_string())
        .append_pair("hdrMode", if config.hdr { "1" } else { "0" })
        .append_pair(
            "virtualDisplay",
            if config.virtual_display { "1" } else { "0" },
        );
    if config.hdr {
        url.query_pairs_mut()
            .append_pair("clientHdrCapVersion", "0")
            .append_pair("clientHdrCapSupportedFlagsInUint32", "0")
            .append_pair("clientHdrCapMetaDataId", "NV_STATIC_METADATA_TYPE_1")
            .append_pair("clientHdrCapDisplayData", "0x0x0x0x0x0x0x0x0x0x0");
    }
    let query = format!(
        "{}{}",
        url.query().unwrap_or_default(),
        launch_url_query_parameters()
    );
    url.set_query(Some(&query));
    #[derive(Deserialize)]
    struct Launch {
        #[serde(rename = "sessionUrl0")]
        url: String,
    }
    let response: Launch =
        xml(&request_body(client.get(url).timeout(START_TIMEOUT).send()).await?)?;
    let session_url =
        Url::parse(&response.url).map_err(|_| Error::Protocol("Invalid GameStream RTSP URL"))?;
    if !matches!(session_url.scheme(), "rtsp" | "rtspenc") || session_url.port().is_none() {
        return Err(Error::Protocol("Invalid GameStream RTSP endpoint"));
    }
    Ok(LaunchResult {
        app_id,
        session_url,
        server,
        config: config.clone(),
        host: host.to_owned(),
        forward_offset: 0,
    })
}

fn endpoint(base: &Url, identity: &ClientIdentity, path: &str) -> Result<Url> {
    let mut uuid = [0; 16];
    openssl::rand::rand_bytes(&mut uuid)?;
    let mut url = base.clone();
    url.set_path(path);
    url.query_pairs_mut()
        .append_pair("uniqueid", identity.unique_id())
        .append_pair("uuid", &hex::encode(uuid));
    Ok(url)
}

async fn get(
    client: &Client,
    base: &Url,
    identity: &ClientIdentity,
    path: &str,
) -> Result<Vec<u8>> {
    request_body(client.get(endpoint(base, identity, path)?).send()).await
}

fn xml<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    #[derive(Deserialize)]
    struct Status {
        #[serde(rename = "@status_code")]
        code: u16,
    }
    let parse_error = |_| Error::Protocol("Invalid GameStream XML response");
    let status: Status = quick_xml::de::from_reader(bytes).map_err(parse_error)?;
    if status.code != 200 {
        return Err(Error::Native("host response", i32::from(status.code)));
    }
    quick_xml::de::from_reader(bytes).map_err(parse_error)
}
