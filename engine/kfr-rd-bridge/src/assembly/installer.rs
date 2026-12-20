use std::{
    env, fs,
    io::{self, Read, Write},
    path::Path,
    time::Duration,
};

use hbb_common::sha2::{Digest, Sha256};
use reqwest::blocking::Client;
use zip::ZipArchive;

use super::cache_dir;

const RELEASES: &str = include_str!("../../../../config/kfr-assembly-releases.tsv");
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);

pub(crate) fn install_missing(
    easytier: bool,
    apollo: bool,
    mut progress: impl FnMut(&str, u8, &str),
) -> Result<(), String> {
    if !easytier && !apollo {
        return Ok(());
    }
    let (target, archive_dir) = match (env::consts::OS, env::consts::ARCH) {
        ("macos", "aarch64") => ("macos-arm64", "easytier-macos-aarch64"),
        ("macos", "x86_64") => ("macos-x64", "easytier-macos-x86_64"),
        ("windows", "x86_64") => ("windows-x64", "easytier-windows-x86_64"),
        ("linux", "x86_64") => ("linux-x64", "easytier-linux-x86_64"),
        _ => return Err("此平台暂无可下载的组件，请使用适用于此设备的安装包。".into()),
    };
    let output = cache_dir().ok_or("找不到个人目录，请重新登录系统后重试。")?;
    let client = Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(DOWNLOAD_TIMEOUT)
        .build()
        .map_err(|_| "无法连接下载服务，请检查网络后重试。")?;
    let step = 90 / (u8::from(easytier) + u8::from(apollo));
    for (needed, key, layout, start) in [
        (
            easytier,
            "easytier",
            Layout::EasyTier {
                archive_dir,
                windows: cfg!(windows),
            },
            0,
        ),
        (
            apollo,
            "apollo",
            Layout::Sunshine,
            if easytier { step } else { 0 },
        ),
    ] {
        if !needed {
            continue;
        }
        let release = RELEASES
            .lines()
            .find_map(|line| {
                let mut fields = line.splitn(4, '\t');
                if fields.next()? != target || fields.next()? != key {
                    return None;
                }
                Some(Release {
                    url: fields.next()?,
                    sha256: fields.next()?,
                })
            })
            .ok_or("此平台暂无可下载的组件，请使用适用于此设备的安装包。")?;
        install_release(&client, release, layout, &output, |stage, part, message| {
            progress(stage, start + part * (step / 3), message);
        })?;
    }
    Ok(())
}

struct Release<'a> {
    url: &'a str,
    sha256: &'a str,
}

enum Layout<'a> {
    EasyTier { archive_dir: &'a str, windows: bool },
    Sunshine,
}

fn install_release(
    client: &Client,
    release: Release<'_>,
    layout: Layout<'_>,
    output: &Path,
    mut progress: impl FnMut(&str, u8, &str),
) -> Result<(), String> {
    let name = match layout {
        Layout::EasyTier { .. } => "EasyTier",
        Layout::Sunshine => "Sunshine",
    };
    let storage_error = |error: io::Error| {
        hbb_common::log::warn!("Assembly component storage error: {:?}", error.kind());
        format!("无法安装 {name}，请检查磁盘空间和组件目录的写入权限后重试。")
    };
    // 下载失败时保留原有组件文件。临时目录与安装目录使用同一文件系统。
    let staging_root = if output.is_dir() {
        output
    } else {
        output.parent().ok_or("无法找到组件安装目录。")?
    };
    fs::create_dir_all(staging_root).map_err(storage_error)?;
    let stage = tempfile::tempdir_in(staging_root).map_err(storage_error)?;
    let archive = stage.path().join(if release.url.ends_with(".dmg") {
        "release.dmg"
    } else {
        "release.zip"
    });
    progress("download", 0, &format!("正在下载 {name}"));
    let network_error = |_| format!("无法下载 {name}，请检查网络后重试。");
    let mut response = client
        .get(release.url)
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .map_err(network_error)?;
    let total_bytes = response.content_length().unwrap_or(0);
    let mut downloaded: u64 = 0;
    let mut last_percent: u8 = 0;
    let mut file = fs::File::create(&archive).map_err(storage_error)?;
    let mut hash = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let count = response
            .read(&mut buffer)
            .map_err(|_| format!("下载 {name} 时连接中断，请检查网络后重试。"))?;
        if count == 0 {
            break;
        }
        file.write_all(&buffer[..count]).map_err(storage_error)?;
        hash.update(&buffer[..count]);
        downloaded = downloaded.saturating_add(count as u64);
        if total_bytes > 0 {
            let percent = ((downloaded.saturating_mul(100)) / total_bytes).min(99) as u8;
            if percent >= last_percent.saturating_add(2) {
                last_percent = percent;
                progress("download", percent, &format!("正在下载 {name}（{percent}%）"));
            }
        }
    }
    drop(file);
    progress("verify", 99, &format!("正在校验 {name}"));
    if format!("{:x}", hash.finalize()) != release.sha256 {
        return Err(format!("{name} 下载文件校验失败，请重试。"));
    }
    progress("extract", 100, &format!("正在安装 {name}"));
    match layout {
        Layout::EasyTier {
            archive_dir,
            windows,
        } => install_easytier(stage.path(), &archive, output, archive_dir, windows),
        Layout::Sunshine => install_sunshine(stage.path(), &archive, output),
    }
    .map_err(storage_error)
}

fn install_easytier(
    stage: &Path,
    archive: &Path,
    output: &Path,
    archive_dir: &str,
    windows: bool,
) -> io::Result<()> {
    let mut zip = ZipArchive::new(fs::File::open(archive)?)?;
    let files: &[&str] = if windows {
        &["Packet.dll", "easytier-core.exe"]
    } else {
        &["easytier-core"]
    };
    for name in files {
        let mut entry = zip.by_name(&format!("{archive_dir}/{name}"))?;
        if !entry.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid EasyTier archive member",
            ));
        }
        let path = stage.join(name);
        let mut file = fs::File::create(&path)?;
        io::copy(&mut entry, &mut file)?;
        #[cfg(unix)]
        if !windows {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o755))?;
        }
    }
    fs::create_dir_all(output)?;
    for name in files {
        fs::rename(stage.join(name), output.join(name))?;
    }
    Ok(())
}

#[cfg(windows)]
fn install_sunshine(stage: &Path, archive: &Path, output: &Path) -> io::Result<()> {
    let expanded = stage.join("host");
    ZipArchive::new(fs::File::open(archive)?)?.extract(&expanded)?;
    let runtime = if expanded.join("sunshine.exe").is_file() {
        expanded
    } else {
        let entries = fs::read_dir(&expanded)?.collect::<io::Result<Vec<_>>>()?;
        match entries.as_slice() {
            [entry] if entry.file_type()?.is_dir() => entry.path(),
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Invalid Sunshine archive layout",
                ));
            }
        }
    };
    if !runtime.join("sunshine.exe").is_file() || !runtime.join("assets").is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Incomplete Sunshine runtime",
        ));
    }
    fs::create_dir_all(output)?;
    let destination = output.join("apollo");
    let backup = stage.path().join("apollo-previous");
    let had_existing = destination.exists();
    if had_existing {
        fs::rename(&destination, &backup)?;
    }
    if let Err(error) = fs::rename(&runtime, &destination) {
        if had_existing {
            let _ = fs::rename(&backup, &destination);
        }
        return Err(error);
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn install_sunshine(stage: &Path, archive: &Path, output: &Path) -> io::Result<()> {
    use std::process::{Command, Stdio};

    let run = |command: &mut Command| {
        let status = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        if !status.success() {
            return Err(io::Error::other(format!(
                "{} exited with {status}",
                command.get_program().to_string_lossy()
            )));
        }
        Ok(())
    };
    let mount = tempfile::tempdir_in(stage.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    run(Command::new("/usr/bin/hdiutil")
        .args(["attach", "-nobrowse", "-readonly", "-mountpoint"])
        .arg(mount.path())
        .arg(archive))?;
    let bundle = stage.join("Sunshine.app");
    let copied = run(Command::new("/usr/bin/ditto")
        .arg(mount.path().join("Sunshine.app"))
        .arg(&bundle));
    if let Err(error) = run(Command::new("/usr/bin/hdiutil")
        .arg("detach")
        .arg(mount.path()))
    {
        // 卸载失败时保留挂载点，防止临时目录清理遍历挂载中的文件。
        std::mem::forget(mount);
        return Err(error);
    }
    copied?;
    if !bundle.join("Contents/MacOS/Sunshine").is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Incomplete Sunshine bundle",
        ));
    }
    let host = output.join("apollo");
    fs::create_dir_all(&host)?;
    fs::rename(bundle, host.join("Sunshine.app"))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn install_sunshine(_: &Path, _: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(test)]
mod tests;
