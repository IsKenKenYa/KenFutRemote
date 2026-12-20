use std::time::Duration;

use reqwest::Url;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    net::TcpListener,
    sync::oneshot,
    time::timeout,
};

use super::*;
use crate::{StreamConfig, web::ServerInfo};

#[tokio::test]
async fn native_rtsp_failure_and_cancellation_release_session_slot() {
    for interrupt in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (cancel, cancelled) = oneshot::channel();
        let server = async {
            let (conn, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(conn);
            let mut request = String::new();
            reader.read_line(&mut request).await.unwrap();
            assert_eq!(
                request,
                format!("OPTIONS rtsp://127.0.0.1:{port}/stream:1 RTSP/1.0\r\n")
            );
            if interrupt {
                cancel.send(()).unwrap();
                reader.read_to_end(&mut Vec::new()).await.unwrap();
            }
        };
        let launch = LaunchResult {
            app_id: 1,
            session_url: Url::parse(&format!("rtsp://192.0.2.1:{}/stream:1", port - 1000)).unwrap(),
            host: "192.0.2.1".into(),
            forward_offset: 0,
            config: StreamConfig::new(1280, 720, 60, 10_000).unwrap(),
            server: quick_xml::de::from_str::<ServerInfo>("<root><appversion>7.1.431.0</appversion><ServerCodecModeSupport>1</ServerCodecModeSupport><PairStatus>1</PairStatus></root>").unwrap(),
        }.with_forwarded_ports(1000).unwrap();
        let slot = SessionSlot::acquire().unwrap();
        assert!(SessionSlot::acquire().is_err());
        let client = MoonlightSession::start(
            slot,
            launch,
            SessionCallbacks {
                video: Box::new(|_| panic!("RTSP failure must not start video")),
                audio: None,
                rumble: Box::new(|_, _, _| panic!("RTSP failure must not start input")),
            },
            async {
                if interrupt {
                    cancelled.await.unwrap();
                } else {
                    std::future::pending().await
                }
            },
        );
        let ((), result) = timeout(Duration::from_secs(4), async {
            tokio::join!(server, client)
        })
        .await
        .unwrap();
        if interrupt {
            assert!(matches!(result, Err(Error::Cancelled)));
        } else {
            assert!(matches!(result, Err(Error::Native("connection", _))));
        }
        assert!(SessionSlot::acquire().is_ok());
    }
}
