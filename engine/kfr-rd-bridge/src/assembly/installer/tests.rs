use std::{io::Cursor, net::Ipv4Addr};

use axum::{Router, routing::get};
use hbb_common::tokio::{self, net::TcpListener, task::JoinSet};
use zip::{ZipWriter, write::SimpleFileOptions};

use super::*;

const BINARY_CONTENTS: &[u8] = b"test executable";

#[tokio::test]
async fn verified_zip_installs_atomically() {
    verify_download(true).await;
}

#[tokio::test]
async fn checksum_mismatch_keeps_destination_untouched() {
    verify_download(false).await;
}

async fn verify_download(valid: bool) {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file(
        "easytier-test/easytier-core",
        SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated),
    )
    .unwrap();
    zip.write_all(BINARY_CONTENTS).unwrap();
    let bytes = zip.finish().unwrap().into_inner();
    let digest = if valid {
        format!("{:x}", Sha256::digest(&bytes))
    } else {
        "0".repeat(64)
    };
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let url = format!("http://{}/component.zip", listener.local_addr().unwrap());
    let mut server = JoinSet::new();
    server.spawn(async move {
        let router = Router::new().route("/component.zip", get(move || async { bytes }));
        axum::serve(listener, router).await.unwrap();
    });

    let root = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let output = root.path().join("bin");
    if !valid {
        fs::create_dir(&output).unwrap();
        fs::write(output.join("easytier-core"), b"existing executable").unwrap();
    }
    let destination = output.clone();
    let mut events = Vec::new();
    let (result, events) = tokio::task::spawn_blocking(move || {
        let client = Client::builder()
            .no_proxy()
            .timeout(CONNECT_TIMEOUT)
            .build()
            .unwrap();
        let result = install_release(
            &client,
            Release {
                url: &url,
                sha256: &digest,
            },
            Layout::EasyTier {
                archive_dir: "easytier-test",
                windows: false,
            },
            &destination,
            |stage, _, _| events.push(stage.to_owned()),
        );
        (result, events)
    })
    .await
    .unwrap();
    server.shutdown().await;

    if valid {
        result.unwrap();
        assert_eq!(
            fs::read(output.join("easytier-core")).unwrap(),
            BINARY_CONTENTS
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(output.join("easytier-core"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o755
            );
        }
        assert!(events.iter().any(|event| event == "extract"));
    } else {
        assert!(result.unwrap_err().contains("校验失败"));
        assert_eq!(
            fs::read(output.join("easytier-core")).unwrap(),
            b"existing executable"
        );
        assert!(!events.iter().any(|event| event == "extract"));
    }
    assert_eq!(fs::read_dir(output).unwrap().count(), 1);
}
