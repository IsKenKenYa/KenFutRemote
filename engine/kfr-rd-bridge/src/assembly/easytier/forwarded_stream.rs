use std::{ffi::c_void, mem::MaybeUninit, net::SocketAddr, time::Duration};

use axum::{Router, routing::get};
use hbb_common::tokio::{
    self,
    io::{self, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream, UdpSocket},
    sync::{mpsc, oneshot},
    time::{interval, sleep, timeout},
};
use kfr_moonlight::{
    ClientIdentity, HostCertificate, MoonlightSession, SessionCallbacks, SessionSlot, StreamConfig,
    launch_desktop,
};

use super::{PortForwardRule, allocate_apollo_forward_offset};
use crate::{assembly::APOLLO_TEST_PORTS, tests::TlsListener};

const LOOPBACK: &str = "127.0.0.1";
const MESH_IP: &str = "192.0.2.1";
const DEADLINE: Duration = Duration::from_secs(5);
const FRAME: &[u8] = include_bytes!("../../multiproto/test_pattern.h264");

#[tokio::test]
async fn streams_idr_through_allocated_ports_with_local_apollo_present() {
    let _ports = APOLLO_TEST_PORTS.lock().await;
    let _default_tcp = [
        TcpListener::bind((LOOPBACK, 47984)).await.unwrap(),
        TcpListener::bind((LOOPBACK, 47989)).await.unwrap(),
        TcpListener::bind((LOOPBACK, 48010)).await.unwrap(),
    ];
    let default_udp = [
        UdpSocket::bind((LOOPBACK, 47998)).await.unwrap(),
        UdpSocket::bind((LOOPBACK, 47999)).await.unwrap(),
        UdpSocket::bind((LOOPBACK, 48000)).await.unwrap(),
    ];
    let _udp_conflict = UdpSocket::bind((LOOPBACK, 58000)).await.unwrap();
    let _tcp_conflict = TcpListener::bind((LOOPBACK, 58110)).await.unwrap();
    let offset = allocate_apollo_forward_offset().unwrap();
    assert!((10_200..=16_900).contains(&offset) && offset % 100 == 0);

    let directory = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let cert_file = directory.path().join("apollo.pem");

    for (offset, advertise) in [(offset, true), (offset, false), (0, true)] {
        let cert = rcgen::generate_simple_self_signed(vec![LOOPBACK.into()]).unwrap();
        std::fs::write(&cert_file, cert.cert.pem()).unwrap();
        let identity = ClientIdentity::load_or_create(directory.path())
            .unwrap()
            .with_host_certificate(HostCertificate::load(&cert_file).unwrap());
        let rtsp = TcpListener::bind((LOOPBACK, 0)).await.unwrap();
        let video = UdpSocket::bind((LOOPBACK, 0)).await.unwrap();
        let audio = UdpSocket::bind((LOOPBACK, 0)).await.unwrap();
        let control = ControlHost::bind();
        let rtsp_addr = rtsp.local_addr().unwrap();
        let video_addr = video.local_addr().unwrap();
        let audio_addr = audio.local_addr().unwrap();
        let control_addr = control.address();

        // 用不同顺序公布端口，只有读取 SETUP 响应才会找到正确的 UDP 目标。
        let [video_port, control_port, audio_port] = match (offset, advertise) {
            (0, _) => [video_addr.port(), control_addr.port(), audio_addr.port()],
            (_, true) => [48000, 47998, 47999],
            (_, false) => [47998, 47999, 48000],
        };
        let (host, rtsp_port) = if offset == 0 {
            (LOOPBACK, rtsp_addr.port())
        } else {
            (MESH_IP, 48010)
        };
        let remote_url = format!("rtsp://{host}:{rtsp_port}/stream:1");
        let local_url = format!("rtsp://{LOOPBACK}:{}/stream:1", rtsp_port + offset);
        let tls = TcpListener::bind((LOOPBACK, 0)).await.unwrap();
        let tls_addr = tls.local_addr().unwrap();
        let http = TcpListener::bind((LOOPBACK, 0)).await.unwrap();
        let http_addr = http.local_addr().unwrap();
        let launch_xml =
            format!("<root status_code=\"200\"><sessionUrl0>{remote_url}</sessionUrl0></root>");
        let app = Router::new()
            .route("/serverinfo", get(|| async { "<root status_code=\"200\"><appversion>7.1.431.-1</appversion><ServerCodecModeSupport>1</ServerCodecModeSupport><PairStatus>1</PairStatus></root>" }))
            .route("/applist", get(|| async { "<root status_code=\"200\"><App><AppTitle>Desktop</AppTitle><ID>1</ID></App></root>" }))
            .route("/launch", get(move || async move { launch_xml }));
        let https = TlsListener::with_certificate(tls, cert);

        let mut https_port = tls_addr.port();
        let tcp_forwarders = if offset == 0 {
            None
        } else {
            let [https, http, rtsp, ..] =
                PortForwardRule::apollo_with_offset(MESH_IP.parse().unwrap(), offset);
            https_port = https.local_port;
            Some((
                TcpListener::bind((LOOPBACK, https.local_port))
                    .await
                    .unwrap(),
                TcpListener::bind((LOOPBACK, http.local_port))
                    .await
                    .unwrap(),
                TcpListener::bind((LOOPBACK, rtsp.local_port))
                    .await
                    .unwrap(),
            ))
        };
        let tcp = async {
            if let Some((https, http, rtsp)) = tcp_forwarders {
                tokio::join!(
                    forward_tcp(https, tls_addr),
                    forward_tcp(http, http_addr),
                    forward_tcp(rtsp, rtsp_addr)
                );
            }
            std::future::pending::<()>().await;
        };
        let udp = async {
            if offset != 0 {
                tokio::join!(
                    forward_udp(video_port + offset, video_addr),
                    forward_udp(control_port + offset, control_addr),
                    forward_udp(audio_port + offset, audio_addr),
                );
            }
            std::future::pending::<()>().await;
        };
        let (played, play) = oneshot::channel();
        let (connected, connect) = oneshot::channel();
        let (frames, mut received) = mpsc::unbounded_channel();
        let expected = [&FRAME[..37], &FRAME[596..]].concat();
        let config = StreamConfig::new(320, 180, 60, 20_000).unwrap();
        let client = async {
            let launch = launch_desktop(LOOPBACK, https_port, &identity, &config)
                .await
                .unwrap()
                .with_forwarded_ports(offset)
                .unwrap();
            let session = MoonlightSession::start(
                SessionSlot::acquire().unwrap(),
                launch,
                SessionCallbacks {
                    video: Box::new(move |frame| frames.send(frame).is_ok()),
                    audio: None,
                    rumble: Box::new(|_, _, _| {}),
                },
                sleep(DEADLINE),
            )
            .await
            .unwrap();
            let frame = timeout(DEADLINE, received.recv()).await;
            tokio::task::spawn_blocking(move || drop(session))
                .await
                .unwrap();
            let frame = frame.unwrap().unwrap();
            assert!(frame.keyframe);
            assert_eq!(frame.annex_b, expected);
            assert!(SessionSlot::acquire().is_ok());
        };
        let exchange = async {
            tokio::join!(
                client,
                serve_rtsp(
                    rtsp,
                    &local_url,
                    advertise.then_some([audio_port, video_port, control_port]),
                    played
                ),
                async { assert_eq!(receive_ping(&audio).await.ip().to_string(), LOOPBACK) },
                async {
                    play.await.unwrap();
                    connect.await.unwrap();
                    send_idr(&video, &expected).await;
                },
            );
        };
        tokio::select! {
            () = exchange => {},
            () = tcp => unreachable!(),
            () = udp => unreachable!(),
            () = control.serve(connected) => unreachable!(),
            result = axum::serve(http, app.clone()) => panic!("HTTP listener exited: {result:?}"),
            result = axum::serve(https, app) => panic!("HTTPS listener exited: {result:?}"),
        }
        for socket in &default_udp {
            assert_eq!(
                socket.try_recv_from(&mut [0; 32]).unwrap_err().kind(),
                io::ErrorKind::WouldBlock
            );
        }
    }
    for port in [47998, 47999, 48000] {
        UdpSocket::bind((LOOPBACK, port + offset)).await.unwrap();
    }
    for port in [47984, 47989, 48010] {
        TcpListener::bind((LOOPBACK, port + offset)).await.unwrap();
    }
}

async fn forward_tcp(listener: TcpListener, remote: SocketAddr) {
    loop {
        let (mut client, _) = listener.accept().await.unwrap();
        let mut server = TcpStream::connect(remote).await.unwrap();
        match io::copy_bidirectional(&mut client, &mut server).await {
            Ok(_) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotConnected
                        | io::ErrorKind::ConnectionReset
                        | io::ErrorKind::BrokenPipe
                ) => {}
            Err(error) => panic!("TCP forwarder failed: {error}"),
        }
    }
}

async fn forward_udp(port: u16, remote: SocketAddr) {
    let local = UdpSocket::bind((LOOPBACK, port)).await.unwrap();
    let relay = UdpSocket::bind((LOOPBACK, 0)).await.unwrap();
    relay.connect(remote).await.unwrap();
    let (mut outbound, mut inbound) = ([0; 2048], [0; 2048]);
    let (size, client) = local.recv_from(&mut outbound).await.unwrap();
    relay.send(&outbound[..size]).await.unwrap();
    loop {
        tokio::select! {
            size = local.recv_from(&mut outbound) => {
                let (size, source) = size.unwrap();
                assert_eq!(source, client);
                relay.send(&outbound[..size]).await.unwrap();
            }
            size = relay.recv(&mut inbound) => {
                local.send_to(&inbound[..size.unwrap()], client).await.unwrap();
            }
        }
    }
}

async fn serve_rtsp(
    rtsp: TcpListener,
    url: &str,
    ports: Option<[u16; 3]>,
    played: oneshot::Sender<()>,
) {
    let description =
        "v=0\r\ns=Apollo loopback\r\nm=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\n";
    for (method, target, media, sdp) in [
        ("OPTIONS", url, None, ""),
        ("DESCRIBE", url, None, description),
        ("SETUP", "streamid=audio/0/0", Some(0), ""),
        ("SETUP", "streamid=video/0/0", Some(1), ""),
        ("SETUP", "streamid=control/13/0", Some(2), ""),
        ("ANNOUNCE", "streamid=control/13/0", None, ""),
        ("PLAY", "/", None, ""),
    ] {
        let mut request = String::new();
        let mut reader = loop {
            let (stream, _) = timeout(DEADLINE, rtsp.accept()).await.unwrap().unwrap();
            let mut reader = BufReader::new(stream);
            if timeout(DEADLINE, reader.read_line(&mut request))
                .await
                .unwrap()
                .unwrap()
                != 0
            {
                break reader;
            }
        };
        assert_eq!(request, format!("{method} {target} RTSP/1.0\r\n"));
        let mut sequence = None;
        let mut length = 0;
        loop {
            let mut line = String::new();
            assert_ne!(reader.read_line(&mut line).await.unwrap(), 0);
            if line == "\r\n" {
                break;
            }
            let (header, value) = line.split_once(':').unwrap();
            if header.eq_ignore_ascii_case("CSeq") {
                sequence = Some(value.trim().to_owned());
            }
            if header.eq_ignore_ascii_case("Content-Length") {
                length = value.trim().parse::<usize>().unwrap();
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).await.unwrap();
        if method == "ANNOUNCE" {
            assert!(String::from_utf8(body).unwrap().contains("m=video "));
        }
        let transport = match (ports, media) {
            (Some(ports), Some(index)) => {
                format!("Transport: unicast;server_port={}\r\n", ports[index])
            }
            _ => String::new(),
        };
        let sequence = sequence.unwrap();
        let response = format!(
            "RTSP/1.0 200 OK\r\nCSeq: {sequence}\r\nSession: loopback\r\n{transport}Content-Length: {}\r\n\r\n{sdp}",
            sdp.len()
        );
        reader
            .get_mut()
            .write_all(response.as_bytes())
            .await
            .unwrap();
    }
    played.send(()).unwrap();
}

async fn receive_ping(socket: &UdpSocket) -> SocketAddr {
    let mut ping = [0; 32];
    let (size, client) = timeout(DEADLINE, socket.recv_from(&mut ping))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&ping[..size], b"PING");
    client
}

async fn send_idr(video: &UdpSocket, annex_b: &[u8]) {
    let client = receive_ping(video).await;
    // 8 字节 GameStream 帧头，之后是样片的 SPS、PPS 和 IDR。
    let payload = [&[1, 0, 0, 2, 0, 0, 0, 0][..], annex_b].concat();
    let chunks = payload.chunks(1024 - 16);
    let count = chunks.len() as u32;
    for (index, chunk) in chunks.enumerate() {
        let index = index as u32;
        let first = index == 0;
        let last = index + 1 == count;
        let mut packet = vec![0x90, if last { 0xe0 } else { 0x60 }];
        packet.extend_from_slice(&(index as u16).to_be_bytes());
        packet.extend_from_slice(&9000_u32.to_be_bytes());
        packet.extend_from_slice(&[0; 8]); // SSRC 和 GameStream RTP 扩展头。
        packet.extend_from_slice(&(index << 8).to_le_bytes());
        packet.extend_from_slice(&1_u32.to_le_bytes());
        packet.extend_from_slice(&[
            1 | (u8::from(first) << 2) | (u8::from(last) << 1),
            0,
            0x10,
            0,
        ]);
        packet.extend_from_slice(&((count << 22) | (index << 12)).to_le_bytes());
        packet.extend_from_slice(chunk);
        assert_eq!(video.send_to(&packet, client).await.unwrap(), packet.len());
    }
}

// 绑定 vendored ENet 的服务端 API，使用与 Moonlight 客户端相同的协议。
struct ControlHost(*mut c_void);

impl ControlHost {
    fn bind() -> Self {
        let address = socket2::SockAddr::from(SocketAddr::from(([127, 0, 0, 1], 0)));
        let mut enet_address = MaybeUninit::zeroed();
        unsafe {
            assert_eq!(enet_initialize(), 0);
            assert_eq!(
                enet_address_set_address(
                    enet_address.as_mut_ptr(),
                    address.as_ptr().cast(),
                    address.len()
                ),
                0
            );
            let host = enet_host_create(libc::AF_INET, enet_address.as_ptr(), 1, 0, 0, 0);
            assert!(!host.is_null());
            Self(host)
        }
    }

    fn address(&self) -> SocketAddr {
        // Unix 的 ENetHost 以 int 类型的套接字描述符开头。
        let fd = unsafe { *self.0.cast::<libc::c_int>() };
        let mut address = MaybeUninit::<libc::sockaddr_in>::uninit();
        let mut length = size_of::<libc::sockaddr_in>() as libc::socklen_t;
        unsafe {
            assert_eq!(
                libc::getsockname(fd, address.as_mut_ptr().cast(), &mut length),
                0
            );
            SocketAddr::from(([127, 0, 0, 1], u16::from_be(address.assume_init().sin_port)))
        }
    }

    async fn serve(&self, connected: oneshot::Sender<()>) {
        let mut connected = Some(connected);
        let mut tick = interval(Duration::from_millis(2));
        loop {
            tick.tick().await;
            let mut event = MaybeUninit::uninit();
            match unsafe { enet_host_service(self.0, event.as_mut_ptr(), 0) } {
                0 => continue,
                1 => {}
                error => panic!("ENet service failed: {error}"),
            }
            let event = unsafe { event.assume_init() };
            match event.kind {
                1 => connected.take().unwrap().send(()).unwrap(),
                3 => unsafe { enet_packet_destroy(event.packet) },
                _ => {}
            }
        }
    }
}

impl Drop for ControlHost {
    fn drop(&mut self) {
        unsafe { enet_host_destroy(self.0) };
    }
}

#[repr(C)]
struct EnetAddress {
    length: libc::socklen_t,
    address: libc::sockaddr_storage,
}

#[repr(C)]
struct EnetEvent {
    kind: libc::c_int,
    peer: *mut c_void,
    channel: u8,
    data: u32,
    packet: *mut c_void,
}

unsafe extern "C" {
    fn enet_initialize() -> libc::c_int;
    fn enet_address_set_address(
        address: *mut EnetAddress,
        source: *const libc::sockaddr,
        size: libc::socklen_t,
    ) -> libc::c_int;
    fn enet_host_create(
        family: libc::c_int,
        address: *const EnetAddress,
        peers: usize,
        channels: usize,
        incoming: u32,
        outgoing: u32,
    ) -> *mut c_void;
    fn enet_host_service(host: *mut c_void, event: *mut EnetEvent, timeout: u32) -> libc::c_int;
    fn enet_host_destroy(host: *mut c_void);
    fn enet_packet_destroy(packet: *mut c_void);
}
