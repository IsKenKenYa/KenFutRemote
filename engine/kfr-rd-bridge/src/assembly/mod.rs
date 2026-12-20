use std::{env, io, net::Ipv4Addr, path::{Path, PathBuf}, process::Child};

use hbb_common::config::Config;
use serde::{Deserialize, Serialize};

pub mod apollo_host;
pub mod easytier;
pub(crate) mod installer;

use apollo_host::ApolloHostSidecar;
use easytier::{EasyTierSidecar, MeshConfig, PortForwardRule, allocate_apollo_forward_offset};

const PREFERRED_ENGINE: &str = "kfr-preferred-engine";

#[cfg(all(test, unix))]
static APOLLO_TEST_PORTS: hbb_common::tokio::sync::Mutex<()> =
    hbb_common::tokio::sync::Mutex::const_new(());

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PreferredEngine {
    Auto,
    ApolloMoonlight,
    Rustdesk,
}

impl PreferredEngine {
    pub(crate) fn get() -> Self {
        match Config::get_option(PREFERRED_ENGINE).as_str() {
            "apollo_moonlight" => Self::ApolloMoonlight,
            "rustdesk" => Self::Rustdesk,
            _ => Self::Auto,
        }
    }

    pub(crate) fn save(self) -> Result<(), String> {
        let value = match self {
            Self::Auto => "auto",
            Self::ApolloMoonlight => "apollo_moonlight",
            Self::Rustdesk => "rustdesk",
        };
        Config::update_options(&[(PREFERRED_ENGINE, value)])
            .map_err(|_| "Could not save preferred engine".into())
    }
}

pub(crate) struct Assembly {
    pub(crate) easytier: EasyTierSidecar,
    pub(crate) apollo: ApolloHostSidecar,
    pub(crate) config_dir: PathBuf,
    mesh_config: Option<MeshConfig>,
    forward: Option<(Ipv4Addr, u16)>,
}

impl Assembly {
    pub(crate) fn new(config_dir: PathBuf) -> Self {
        Self {
            easytier: EasyTierSidecar::with_log_dir(config_dir.join("logs")),
            apollo: ApolloHostSidecar::new(config_dir.clone(), false),
            config_dir,
            mesh_config: None,
            forward: None,
        }
    }

    pub(crate) fn start_mesh(&mut self, config: MeshConfig) -> io::Result<()> {
        self.easytier.refresh_binary();
        let status = self.easytier.status();
        if status.available && (!status.running || self.mesh_config.as_ref() != Some(&config)) {
            let forward = match self.forward {
                Some((target, offset)) if target != config.mesh_ipv4 => {
                    let offset = if status.running {
                        offset
                    } else {
                        allocate_apollo_forward_offset()?
                    };
                    Some((target, offset))
                }
                _ => None,
            };
            let rules =
                forward.map(|(target, offset)| PortForwardRule::apollo_with_offset(target, offset));
            self.easytier.start(&config, rules.as_slice().as_flattened())?;
            self.forward = forward;
        }
        self.mesh_config = Some(config);
        Ok(())
    }

    pub(crate) fn resume_mesh(&mut self) -> io::Result<()> {
        if let Some(config) = self.mesh_config.clone() {
            self.start_mesh(config)?;
        }
        Ok(())
    }

    pub(crate) fn forward_apollo(&mut self, target: Ipv4Addr) -> io::Result<u16> {
        let available = self.easytier.status().available;
        let config = self.mesh_config.as_ref().filter(|_| available).ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotConnected, "EasyTier is unavailable")
        })?;
        if target == config.mesh_ipv4 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Cannot forward Apollo to the local mesh address",
            ));
        }
        if let Some((active, offset)) = self.forward
            && active == target
            && self.easytier.status().running
        {
            return Ok(offset);
        }
        let offset = allocate_apollo_forward_offset()?;
        self.easytier
            .start(config, &PortForwardRule::apollo_with_offset(target, offset))?;
        self.forward = Some((target, offset));
        Ok(offset)
    }

    pub(crate) fn stop_mesh(&mut self) -> io::Result<()> {
        self.easytier.stop()?;
        self.mesh_config = None;
        self.forward = None;
        Ok(())
    }
}

fn cache_dir() -> Option<PathBuf> {
    env::home_dir().map(|home| home.join(".cache/kfr-assembly/bin"))
}

fn find_binary(
    exe_dir: Option<&Path>,
    cache: Option<&Path>,
    names: &[&str],
    probe: fn(&Path) -> Option<PathBuf>,
) -> Option<PathBuf> {
    let in_dir = |dir: &Path| names.iter().find_map(|name| probe(&dir.join(name)));
    if let Some(dir) = exe_dir {
        let resources = if cfg!(target_os = "macos") && dir.ends_with("Contents/MacOS") {
            dir.parent().map(|contents| contents.join("Resources"))
        } else {
            None
        };
        let sidecars = resources.as_deref().unwrap_or(dir).join("sidecars");
        if let Some(found) = in_dir(&sidecars)
            .or_else(|| in_dir(dir))
            .or_else(|| resources.as_deref().and_then(in_dir))
        {
            return Some(found);
        }
    }
    cache.and_then(in_dir)
}

fn stop_child(child: &mut Child) -> io::Result<()> {
    if child.try_wait()?.is_none() {
        if let Err(error) = child.kill() {
            return if child.try_wait()?.is_some() {
                Ok(())
            } else {
                Err(error)
            };
        }
        child.wait()?;
    }
    Ok(())
}
