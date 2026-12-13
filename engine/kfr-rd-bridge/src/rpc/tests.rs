use super::call;
use serde_json::json;

pub(crate) fn verify_multi_protocol_rpcs() {
    let assembly = call("get_assembly_status", "{}").unwrap();
    assert_eq!(assembly["easytier"]["running"], false);
    assert!(assembly["easytier"]["available"].is_boolean());
    assert!(assembly["apollo"]["available"].is_boolean());
    assert_eq!(assembly["apollo"]["running"], false);
    assert_eq!(assembly["apollo"]["admin_port"], 47990);
    assert_eq!(assembly["peer_caps"], json!({}));
    assert_eq!(
        call("set_apollo_host_enabled", r#"{"enabled":false}"#).unwrap()["apollo"]["running"],
        false
    );
    assert_eq!(assembly["moonlight_available"], true);
    assert_eq!(assembly["preferred_engine"], "auto");
    assert_eq!(call("get_preferred_engine", "{}").unwrap()["engine"], "auto");
    for engine in ["apollo_moonlight", "rustdesk", "auto"] {
        assert_eq!(call("set_preferred_engine", &json!({"engine":engine}).to_string()).unwrap()["engine"], engine);
        assert_eq!(call("get_assembly_status", "{}").unwrap()["preferred_engine"], engine);
    }
    assert!(call("set_preferred_engine", r#"{"engine":"unknown"}"#).is_err());
    assert!(call("get_assembly_status", r#"{"unexpected":true}"#).is_err());

    assert_eq!(call("get_transport_mode", "{}").unwrap()["mode"], "auto");
    assert_eq!(
        call("set_transport_mode", r#"{"mode":"usb_wired"}"#).unwrap(),
        json!({"ok":true, "mode":"usb_wired"})
    );
    assert_eq!(
        call("get_transport_mode", "{}").unwrap()["mode"],
        "usb_wired"
    );
    assert!(call("get_transport_mode", "{}").unwrap()["usb_interfaces"].is_array());
    assert!(call("set_transport_mode", r#"{"mode":"unsupported"}"#).is_err());
    call("set_transport_mode", r#"{"mode":"auto"}"#).unwrap();
    assert_eq!(
        call("get_stream_bitrate", "{}").unwrap(),
        json!({"bitrate_mbps":0, "chroma_444":false})
    );
    for bitrate in [-1, 1, 4, 501] {
        let error = call(
            "set_stream_bitrate",
            &json!({"bitrate_mbps":bitrate}).to_string(),
        )
        .unwrap_err();
        assert!(error.contains("5 through 500"));
    }
    assert_eq!(
        call(
            "set_stream_bitrate",
            r#"{"bitrate_mbps":500,"chroma_444":true}"#
        )
        .unwrap(),
        json!({"ok":true, "bitrate_mbps":500, "chroma_444":true})
    );
    assert_eq!(
        call("get_stream_bitrate", "{}").unwrap(),
        json!({"bitrate_mbps":500, "chroma_444":true})
    );
    assert_eq!(
        call("set_stream_bitrate", r#"{"bitrate_mbps":0}"#).unwrap(),
        json!({"ok":true, "bitrate_mbps":0, "chroma_444":false})
    );
}

pub(crate) fn verify_auto_lock_rpcs() {
    use hbb_common::config::{Config2, load_path};

    assert_eq!(
        call("get_auto_lock_on_disconnect", "{}").unwrap(),
        json!({"enabled": false})
    );
    for enabled in [true, false] {
        let params = json!({"enabled": enabled});
        assert_eq!(
            call("set_auto_lock_on_disconnect", &params.to_string()).unwrap(),
            json!({"ok": true, "enabled": enabled}),
        );
        assert_eq!(call("get_auto_lock_on_disconnect", "{}").unwrap(), params);
        let stored: Config2 = load_path(Config2::file());
        assert_eq!(
            stored.options["kfr-auto-lock-on-disconnect"],
            if enabled { "Y" } else { "N" },
        );
    }
    for invalid in [
        "{}",
        r#"{"enabled":"true"}"#,
        r#"{"enabled":1}"#,
        r#"{"enabled":true,"extra":0}"#,
    ] {
        assert_eq!(
            call("set_auto_lock_on_disconnect", invalid).unwrap_err(),
            "Invalid RPC parameters"
        );
    }
    assert_eq!(
        call("get_auto_lock_on_disconnect", r#"{"enabled":true}"#).unwrap_err(),
        "Invalid RPC parameters",
    );
    assert_eq!(
        call("get_auto_lock_on_disconnect", "{}").unwrap(),
        json!({"enabled": false})
    );
}
