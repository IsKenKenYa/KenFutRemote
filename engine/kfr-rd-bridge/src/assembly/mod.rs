use std::{io, path::PathBuf, process::Child};

pub mod apollo_host;
pub mod easytier;

use apollo_host::ApolloHostSidecar;
use easytier::{EasyTierSidecar, MeshConfig};

pub(crate) struct Assembly {
    pub(crate) easytier: EasyTierSidecar,
    pub(crate) apollo: ApolloHostSidecar,
    mesh_config: Option<MeshConfig>,
}

impl Assembly {
    pub(crate) fn new(config_dir: PathBuf) -> Self {
        Self {
            easytier: EasyTierSidecar::default(),
            apollo: ApolloHostSidecar::new(config_dir, false),
            mesh_config: None,
        }
    }

    pub(crate) fn start_mesh(&mut self, config: MeshConfig) -> io::Result<()> {
        self.easytier.refresh_binary();
        let status = self.easytier.status();
        if status.available && (!status.running || self.mesh_config.as_ref() != Some(&config)) {
            self.easytier.start(&config, &[])?;
            self.mesh_config = Some(config);
        }
        Ok(())
    }

    pub(crate) fn stop_mesh(&mut self) -> io::Result<()> {
        self.easytier.stop()?;
        self.mesh_config = None;
        Ok(())
    }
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
