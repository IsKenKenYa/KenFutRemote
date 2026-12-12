use hbb_common::config::{Config, Config2, PeerConfig};
use serde_json::{Value, json};

use crate::rpc::format_device_id;

use super::call as rpc;

#[test]
fn device_id_groups_ascii_digits_and_preserves_other_ids() {
    for (raw, expected) in [
        ("", "—"),
        (" \t\n", "—"),
        ("104397098", "104 397 098"),
        ("1881846512", "188 184 651 2"),
        ("\u{85}12 3456\u{a0}", "123 456"),
        (" 12 345 ", "12 345"),
        (" 192.168.1.20 ", "192.168.1.20"),
        (" １２３４５６ ", "１２３４５６"),
        (" 123\t456 ", "123\t456"),
    ] {
        assert_eq!(format_device_id(raw), expected, "{raw:?}");
    }
}

pub(super) fn verify_stream_preferences() {
    use base::message_proto::supported_decoding::PreferCodec;
    use scrap::codec::Decoder;

    let peer = "123456789";
    for (preset, fps, quality) in [
        ("balanced_60", 60, "best"),
        ("smooth_144", 144, "best"),
        ("ultra_240", 240, "best"),
    ] {
        assert_eq!(
            rpc("set_stream_preset", json!({"preset":preset, "peer_id":peer})),
            json!({"ok":true, "preset":preset, "target_fps":fps}),
        );
        let config = PeerConfig::load(peer);
        assert_eq!(config.options["kfr-stream-preset"], preset);
        assert_eq!(config.options["custom-fps"], fps.to_string());
        assert_eq!(config.image_quality, quality);
    }
    assert_eq!(
        rpc("set_stream_preset", json!({"preset":"smooth_144"})),
        json!({"ok":true, "preset":"smooth_144", "target_fps":144}),
    );
    assert_eq!(Config::get_option("custom-fps"), "144");
    assert_eq!(PeerConfig::load(peer).options["custom-fps"], "240");
    for (codec, expected) in [
        ("h265", PreferCodec::H265),
        ("h264", PreferCodec::H264),
        ("av1", PreferCodec::AV1),
        ("auto", PreferCodec::Auto),
    ] {
        assert_eq!(
            rpc("set_preferred_codec", json!({"codec":codec, "peer_id":peer})),
            json!({"ok":true, "codec":codec}),
        );
        assert_eq!(Config::get_option("codec-preference"), codec);
        assert_eq!(PeerConfig::load(peer).options["codec-preference"], codec);
        for id in [peer, "peer-without-override"] {
            let capabilities = Decoder::supported_decodings(Some(id), false, None, &vec![]);
            assert_eq!(capabilities.prefer.enum_value().unwrap(), expected);
        }
    }
    let legacy_peer = "legacy-auto-peer";
    PeerConfig::default().store(legacy_peer);
    assert_eq!(rpc("set_preferred_codec", json!({"codec":"h265"}))["ok"], true);
    for (id, expected) in [(legacy_peer, PreferCodec::H265), (peer, PreferCodec::Auto)] {
        let capabilities = Decoder::supported_decodings(Some(id), false, None, &vec![]);
        assert_eq!(capabilities.prefer.enum_value().unwrap(), expected);
    }
    let future_peer = "future-peer";
    assert_eq!(
        rpc("set_stream_preset", json!({"preset":"balanced_60", "peer_id":future_peer}))["ok"],
        true,
    );
    assert_eq!(
        rpc("set_preferred_codec", json!({"codec":"av1", "peer_id":future_peer}))["ok"],
        true,
    );
    rpc("list_peers", json!({}));
    let saved = PeerConfig::load(future_peer);
    assert_eq!(saved.options["kfr-stream-preset"], "balanced_60");
    assert_eq!(saved.options["codec-preference"], "av1");
    assert_eq!(rpc("set_preferred_codec", json!({"codec":"auto"}))["ok"], true);
    for (method, invalid) in [
        ("set_stream_preset", json!({"preset":"240"})),
        ("set_stream_preset", json!({"preset":"balanced_60", "peer_id":"../peer"})),
        ("set_stream_preset", json!({"preset":"balanced_60", "session_handle":0})),
        ("set_preferred_codec", json!({"codec":"hevc"})),
        ("set_preferred_codec", json!({"codec":"h265", "peer_id":""})),
        ("set_preferred_codec", json!({"codec":"h265", "session_handle":0})),
    ] {
        assert_eq!(rpc(method, invalid)["ok"], false);
    }
    assert_eq!(Config::get_option("custom-fps"), "144");
    assert_eq!(Config::get_option("codec-preference"), "auto");
}

pub(super) fn verify_permanent_password() {
    assert_eq!(
        rpc("get_permanent_password_status", json!({})),
        json!({"has_password": false, "verification_method": "use-both-passwords", "allow_same_account": true})
    );
    for invalid in [json!("invalid"), Value::Null, json!(1)] {
        assert_eq!(
            rpc(
                "set_permanent_password",
                json!({"password": "TEST_TOKEN", "verification_method": invalid})
            )["ok"],
            false
        );
    }
    assert_eq!(
        rpc("get_permanent_password_status", json!({}))["has_password"],
        false
    );
    assert_eq!(
        rpc(
            "set_permanent_password",
            json!({"password": "TEST_TOKEN", "verification_method": "use-permanent-password"})
        ),
        json!({"ok": true})
    );
    assert_eq!(
        rpc("get_permanent_password_status", json!({})),
        json!({"has_password": true, "verification_method": "use-permanent-password", "allow_same_account": true})
    );
    assert!(Config::file().is_file());
    assert!(
        !std::fs::read_to_string(Config::file())
            .unwrap()
            .contains("TEST_TOKEN")
    );
    for method in ["use-temporary-password", "use-both-passwords", "use-permanent-password"] {
        assert_eq!(
            rpc("set_approve_mode", json!({"verification_method":method})),
            json!({"ok":true, "verification_method":method})
        );
        let status = rpc("get_permanent_password_status", json!({}));
        assert_eq!(status["has_password"], true);
        assert_eq!(status["verification_method"], method);
    }
    assert_eq!(rpc("set_approve_mode", json!({"verification_method":"click"}))["ok"], false);
    assert_eq!(
        rpc("clear_permanent_password", json!({})),
        json!({"ok":true, "has_password":false})
    );
    assert_eq!(
        rpc("get_permanent_password_status", json!({})),
        json!({"has_password": false, "verification_method": "use-permanent-password", "allow_same_account": true})
    );
    assert_eq!(
        rpc("set_allow_same_account", json!({"enabled": false})),
        json!({"ok": true, "allow_same_account": false})
    );
    assert_eq!(
        rpc("get_permanent_password_status", json!({}))["allow_same_account"],
        false
    );
    assert_eq!(
        rpc("set_allow_same_account", json!({"enabled": true})),
        json!({"ok": true, "allow_same_account": true})
    );

    for (path, params) in [
        (Config::file(), json!({"password": "TEST_TOKEN"})),
        (
            Config2::file(),
            json!({"password":"", "verification_method":"use-both-passwords"}),
        ),
    ] {
        let original = path.with_extension("test-backup");
        std::fs::rename(&path, &original).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert_eq!(rpc("set_permanent_password", params)["ok"], false);
        assert_eq!(
            rpc("get_permanent_password_status", json!({})),
            json!({"has_password": false, "verification_method": "use-permanent-password", "allow_same_account": true})
        );
        std::fs::remove_dir(&path).unwrap();
        std::fs::rename(original, path).unwrap();
    }
}

pub(super) fn verify_audio_devices() {
    let response = rpc("list_audio_devices", json!({}));
    let devices = response["devices"].as_array().unwrap();
    assert_eq!(devices[0], json!({"id":"default", "name":"System Default", "is_default":true}));
    assert_eq!(rpc("set_audio_device", json!({"device_id":"unknown"}))["ok"], false);
    if let Some(device) = devices.get(1) {
        let id = &device["id"];
        assert_eq!(rpc("set_audio_device", json!({"device_id":id})), json!({"ok":true, "selected":id}));
        assert_eq!(rpc("list_audio_devices", json!({}))["selected"], *id);
    }
    assert_eq!(
        rpc("set_audio_device", json!({"device_id":"default"})),
        json!({"ok":true, "selected":"default"})
    );
    assert_eq!(rpc("list_audio_devices", json!({}))["selected"], "default");
}
