use std::path::PathBuf;

use base::message_proto::{file_response, message, FileTransfer, Hash, LoginRequest, Message};
use hbb_common::{
    config::{Config, APP_DIR},
    password_security,
    protobuf::Message as _,
    tcp::FramedStream,
    tokio::{
        self,
        net::{TcpListener, TcpStream},
        sync::mpsc,
        task::JoinHandle,
        time,
    },
    Stream,
};
use sha2::{Digest, Sha256};

use super::{
    clear_hook, control, set_hook, IncomingControl::*, IncomingEvent, IncomingEventKind::*,
};
use crate::server::{admit_unauthorized, new_for_test, Connection, ServerPtr, CHILD_PROCESS};

#[tokio::test(flavor = "multi_thread")]
async fn kfr_embedded_cm_handles_password_and_click_logins_without_a_child() {
    let directory =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("cm-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&directory).unwrap();
    let _fixture = ConfigDirectory(
        std::mem::replace(
            &mut *APP_DIR.write().unwrap(),
            directory.to_str().unwrap().to_owned(),
        ),
        directory.clone(),
    );
    Config::set_option("enable-file-transfer".into(), "Y".into());
    Config::set_option("approve-mode".into(), "password".into());
    Config::set_option("verification-method".into(), "use-both-passwords".into());
    assert!(Config::set_permanent_password("TEST_TOKEN"));
    let (events, mut incoming) = mpsc::unbounded_channel();
    set_hook(move |event| {
        events.send(event).ok();
    });
    let server = new_for_test();
    let child_count = CHILD_PROCESS.lock().unwrap().len();

    let (mut peer, task, _) = connect(&server, 61_001, Some("incorrect"), &directory).await;
    assert!(matches!(
        login_response(&mut peer).await,
        base::message_proto::login_response::Union::Error(_)
    ));
    assert!(incoming.try_recv().is_err());
    assert!(control(61_001, Accept).is_err());
    drop(peer);
    join(task).await;

    for (id, permanent) in [(61_002, true), (61_003, false)] {
        let temporary = password_security::temporary_password();
        let password = if permanent { "TEST_TOKEN" } else { &temporary };
        let (mut peer, task, _) = connect(&server, id, Some(password), &directory).await;
        assert!(matches!(
            login_response(&mut peer).await,
            base::message_proto::login_response::Union::PeerInfo(_)
        ));
        assert_eq!(event(&mut incoming).await.kind, Connected);
        let listing = next_matching(&mut peer, |message| match message {
            message::Union::FileResponse(response) => match response.union {
                Some(file_response::Union::Dir(directory)) => Some(directory),
                _ => None,
            },
            _ => None,
        })
        .await;
        assert_eq!(listing.path, directory.to_str().unwrap());
        assert!(control(id as u32, Accept).is_err());
        assert_eq!(control(id as u32, Disconnect), Ok(()));
        assert_eq!(event(&mut incoming).await.kind, Closed);
        assert!(control(id as u32, Disconnect).is_err());
        join(task).await;
        assert_ne!(password_security::temporary_password(), temporary);
    }

    Config::set_option("approve-mode".into(), "click".into());
    let (mut peer, task, _) = connect(&server, 61_004, None, &directory).await;
    let request = event(&mut incoming).await;
    assert_eq!(request.kind, Request);
    assert_eq!(request.conn_id, 61_004);
    assert_eq!(request.peer_id, "peer-example");
    assert_eq!(request.name, "Example peer");
    assert_eq!(request.ip, "127.0.0.1".parse::<std::net::IpAddr>().unwrap());
    assert!(control(61_004, Disconnect).is_err());
    assert_eq!(control(61_004, Accept), Ok(()));
    assert!(control(61_004, Accept).is_err());
    assert!(matches!(
        login_response(&mut peer).await,
        base::message_proto::login_response::Union::Error(_)
    ));
    assert!(matches!(
        login_response(&mut peer).await,
        base::message_proto::login_response::Union::PeerInfo(_)
    ));
    assert_eq!(event(&mut incoming).await.kind, Connected);
    drop(peer);
    assert_eq!(event(&mut incoming).await.kind, Closed);
    join(task).await;

    let (_peer, task, _) = connect(&server, 61_005, None, &directory).await;
    assert_eq!(event(&mut incoming).await.kind, Request);
    assert_eq!(control(61_005, Reject), Ok(()));
    assert_eq!(event(&mut incoming).await.kind, Closed);
    assert!(control(61_005, Accept).is_err());
    join(task).await;
    assert_eq!(CHILD_PROCESS.lock().unwrap().len(), child_count);

    Config::set_option("approve-mode".into(), "both".into());
    let totp = crate::auth_2fa::TOTPInfo {
        name: "example.test".into(),
        digits: 6,
        secret: b"TEST_TOKEN_0123456789".to_vec(),
        ..Default::default()
    };
    Config::set_option("2fa".into(), totp.into_string().unwrap());
    let (mut peer, task, hash) = connect(&server, 61_006, None, &directory).await;
    assert_eq!(event(&mut incoming).await.kind, Request);
    send_login(&mut peer, &hash, 61_006, Some("TEST_TOKEN"), &directory).await;
    let base::message_proto::login_response::Union::Error(error) = login_response(&mut peer).await
    else {
        panic!("Expected 2FA challenge");
    };
    assert_eq!(error, crate::client::REQUIRE_2FA);
    assert!(control(61_006, Accept).is_err());
    assert_eq!(control(61_006, Reject), Ok(()));
    assert_eq!(event(&mut incoming).await.kind, Closed);
    join(task).await;
    Config::set_option("2fa".into(), String::new());

    let (_peer, task, _) = connect(&server, 61_007, None, &directory).await;
    assert_eq!(event(&mut incoming).await.kind, Request);
    clear_hook();
    assert!(control(61_007, Accept).is_err());
    join(task).await;
}

struct ConfigDirectory(String, PathBuf);

impl Drop for ConfigDirectory {
    fn drop(&mut self) {
        clear_hook();
        Config::set_permanent_password("");
        for name in [
            "enable-file-transfer",
            "approve-mode",
            "verification-method",
            "2fa",
        ] {
            Config::set_option(name.to_owned(), String::new());
        }
        *APP_DIR.write().unwrap() = std::mem::take(&mut self.0);
        std::fs::remove_dir_all(&self.1).unwrap();
    }
}

async fn connect(
    server: &ServerPtr,
    id: i32,
    password: Option<&str>,
    directory: &std::path::Path,
) -> (Stream, JoinHandle<()>, Hash) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let client = TcpStream::connect(addr).await.unwrap();
    let (socket, peer) = listener.accept().await.unwrap();
    let unauthorized = admit_unauthorized(id, peer.ip()).unwrap();
    let task = tokio::spawn(Connection::start(
        peer,
        Stream::Tcp(FramedStream::from(socket, peer)),
        id,
        std::sync::Arc::downgrade(server),
        Default::default(),
        unauthorized,
    ));
    let mut client = Stream::Tcp(FramedStream::from(client, addr));
    let hash: Hash = next_matching(&mut client, |message| match message {
        message::Union::Hash(hash) => Some(hash),
        _ => None,
    })
    .await;
    send_login(&mut client, &hash, id, password, directory).await;
    (client, task, hash)
}

async fn send_login(
    client: &mut Stream,
    hash: &Hash,
    id: i32,
    password: Option<&str>,
    directory: &std::path::Path,
) {
    let proof = password.map_or_else(Vec::new, |password| {
        let first = Sha256::digest([password.as_bytes(), hash.salt.as_bytes()].concat());
        Sha256::digest([first.as_slice(), hash.challenge.as_bytes()].concat()).to_vec()
    });
    let mut login = LoginRequest {
        username: Config::get_id(),
        password: proof.into(),
        my_id: "peer-example".into(),
        my_name: "Example peer".into(),
        version: "1.4.7".into(),
        session_id: id as u64,
        ..Default::default()
    };
    login.set_file_transfer(FileTransfer {
        dir: directory.to_str().unwrap().to_owned(),
        ..Default::default()
    });
    let mut message = Message::new();
    message.set_login_request(login);
    client.send(&message).await.unwrap();
}

async fn next_matching<T>(peer: &mut Stream, pick: impl Fn(message::Union) -> Option<T>) -> T {
    time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let bytes = peer.next().await.unwrap().unwrap();
            if let Some(value) = Message::parse_from_bytes(&bytes)
                .unwrap()
                .union
                .and_then(&pick)
            {
                break value;
            }
        }
    })
    .await
    .unwrap()
}

async fn login_response(peer: &mut Stream) -> base::message_proto::login_response::Union {
    next_matching(peer, |message| match message {
        message::Union::LoginResponse(response) => response.union,
        _ => None,
    })
    .await
}

async fn event(receiver: &mut mpsc::UnboundedReceiver<IncomingEvent>) -> IncomingEvent {
    time::timeout(std::time::Duration::from_secs(5), receiver.recv())
        .await
        .unwrap()
        .unwrap()
}

async fn join(task: JoinHandle<()>) {
    time::timeout(std::time::Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
}
