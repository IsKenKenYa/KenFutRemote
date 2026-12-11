use super::*;

/// 读取共享目录中已经写完的配置，只更新本进程缓存。
pub fn reload_runtime_config() -> crate::ResultType<()> {
    let mut identity = CONFIG.write().unwrap();
    let mut settings = CONFIG2.write().unwrap();
    let mut local = LOCAL_CONFIG.write().unwrap();
    let mut next_identity: Config = read_config(Config::file(), "identity", false)?;
    Config::validate_or_decrypt_permanent_password_storage(&mut next_identity)?;
    if !next_identity.enc_id.is_empty() {
        let (id, decrypted, _) =
            decrypt_str_or_original(&next_identity.enc_id, PASSWORD_ENC_VERSION);
        if !decrypted || id.is_empty() {
            return Err(anyhow!("Could not decrypt the shared device ID"));
        }
        next_identity.id = id;
    }
    if next_identity.id.is_empty() || next_identity.id != identity.id {
        return Err(anyhow!("Shared device ID changed; restart the host"));
    }

    let mut next_settings: Config2 = read_config(Config2::file(), "server settings", true)?;
    if let Some(socks) = &mut next_settings.socks {
        socks.password = decrypt_str_or_original(&socks.password, PASSWORD_ENC_VERSION).0;
    }
    next_settings.unlock_pin =
        decrypt_str_or_original(&next_settings.unlock_pin, PASSWORD_ENC_VERSION).0;
    let next_local = read_config(Config::file_("_local"), "account settings", true)?;

    *identity = next_identity;
    *settings = next_settings;
    *local = next_local;
    #[cfg(target_os = "macos")]
    let key_pair = identity.key_pair.clone();
    drop(local);
    drop(settings);
    drop(identity);
    #[cfg(target_os = "macos")]
    Config::invalidate_key_pair_cache_if_changed(&key_pair);
    Ok(())
}

fn read_config<T: serde::Serialize + serde::de::DeserializeOwned + Default>(
    path: PathBuf,
    name: &str,
    optional: bool,
) -> crate::ResultType<T> {
    match confy::load_path(path) {
        Ok(value) => Ok(value),
        Err(confy::ConfyError::GeneralLoadError(error))
            if optional && error.kind() == std::io::ErrorKind::NotFound =>
        {
            Ok(T::default())
        }
        // TOML 错误可能包含配置原文。此处只返回出错的配置类别。
        Err(_) => Err(anyhow!("Could not read shared {name}")),
    }
}
