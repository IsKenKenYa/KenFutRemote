use std::{fs::OpenOptions, io::ErrorKind, path::Path};

use fs2::FileExt;
use serde_derive::{Deserialize, Serialize};

use crate::{
    anyhow::anyhow,
    config::{store_path, Config},
    ResultType,
};

#[derive(Default, Deserialize, Serialize)]
struct Password {
    value: String,
}

pub(super) fn get(path: &Path, rotate: bool) -> ResultType<String> {
    if !rotate {
        if let Some(password) = read(path)? {
            return Ok(password.value);
        }
    }

    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let lock = options.open(path.with_extension("lock"))?;
    FileExt::lock_exclusive(&lock)?;
    let previous = read(path)?;
    if !rotate {
        if let Some(password) = previous {
            return Ok(password.value);
        }
    }
    let value = loop {
        let value = Config::get_auto_numeric_password(6);
        if previous.as_ref().map(|password| &password.value) != Some(&value) {
            break value;
        }
    };
    store_path(
        path.to_owned(),
        Password {
            value: value.clone(),
        },
    )
    .map_err(|_| anyhow!("Could not save shared temporary password"))?;
    Ok(value)
}

fn read(path: &Path) -> ResultType<Option<Password>> {
    match confy::load_path::<Password>(path) {
        Ok(password)
            if password.value.len() == 6 && password.value.bytes().all(|b| b.is_ascii_digit()) =>
        {
            Ok(Some(password))
        }
        Err(confy::ConfyError::GeneralLoadError(error)) if error.kind() == ErrorKind::NotFound => {
            Ok(None)
        }
        _ => Err(anyhow!("Could not read shared temporary password")),
    }
}
