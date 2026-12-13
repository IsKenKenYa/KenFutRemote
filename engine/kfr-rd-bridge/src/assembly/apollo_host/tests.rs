use super::*;

#[cfg(unix)]
mod pairing;

#[test]
fn managed_install_keeps_credential_and_config_files_private() {
    let root = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let personal = root.path().join("personal-sunshine.conf");
    fs::write(&personal, "personal settings").unwrap();
    let config_dir = root.path().join("KenFutRemote");
    let host = ApolloHostSidecar::new(config_dir.clone(), true);

    let managed = host.prepare().unwrap();
    let config = fs::read_to_string(config_dir.join("kfr-apollo.conf")).unwrap();
    for setting in [
        "origin_web_ui_allowed = pc",
        "upnp = disabled",
        "port = 47989",
        "fec_percentage = 20",
        "hevc_mode = 3",
        "av1_mode = 3",
        "min_threads = 2",
    ] {
        assert!(config.lines().any(|line| line == setting), "{setting}");
    }
    assert_eq!(
        config.contains("always_use_virtual_display = enabled"),
        cfg!(windows)
    );
    assert_eq!(fs::read_to_string(personal).unwrap(), "personal settings");
    assert!(managed.password.len() >= 32);
    assert!(host.prepare().unwrap().password == managed.password);
    let other = ApolloHostSidecar::new(root.path().join("other"), false);
    assert!(other.prepare().unwrap().password != managed.password);
    let credentials = fs::read_to_string(app_data(&managed.home).join("admin.json")).unwrap();
    assert!(!credentials.contains(&managed.password));
    assert!(!config.contains(&managed.password));
    let status =
        serde_json::to_string(&ApolloHostSidecar::new(config_dir, false).status()).unwrap();
    assert!(!status.contains(&managed.password));
    #[cfg(unix)]
    for path in [
        managed.home.join("admin-password"),
        app_data(&managed.home).join("admin.json"),
    ] {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}
