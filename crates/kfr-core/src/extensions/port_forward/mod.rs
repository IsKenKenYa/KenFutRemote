//! Validation and lifecycle bookkeeping for session-scoped TCP forwards.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};

use kfr_protocol::extensions::sidecar::{PortForwardRule, PortForwardStatus};
use thiserror::Error;

pub const FORBIDDEN_ADMIN_PORT: u16 = 47_990;

#[derive(Debug, Clone, Copy, Error, PartialEq, Eq)]
pub enum PortForwardError {
    #[error("forwarding port must be nonzero")]
    ZeroPort,
    #[error("Apollo admin HTTPS port 47990 cannot be forwarded")]
    ForbiddenAdminPort,
    #[error("forward ID must be nonempty")]
    InvalidId,
    #[error("local bind must be an IP socket address")]
    InvalidBind,
    #[error("remote target must be a hostname or unicast IP address without a port")]
    InvalidTarget,
    #[error("forward ID is already registered")]
    DuplicateId,
    #[error("forward ID is unregistered")]
    UnknownRule,
    #[error("forward is inactive")]
    InactiveRule,
}

pub fn validate_port(port: u16) -> Result<(), PortForwardError> {
    match port {
        0 => Err(PortForwardError::ZeroPort),
        FORBIDDEN_ADMIN_PORT => Err(PortForwardError::ForbiddenAdminPort),
        _ => Ok(()),
    }
}

/// Validates both endpoints before they can be handed to a TCP socket.
pub fn validate_rule(rule: &PortForwardRule) -> Result<SocketAddr, PortForwardError> {
    validate_port(rule.remote_port)?;
    let local = rule
        .local_bind
        .parse::<SocketAddr>()
        .map_err(|_| PortForwardError::InvalidBind)?;
    validate_port(local.port())?;
    if rule.id.trim().is_empty() {
        return Err(PortForwardError::InvalidId);
    }
    if !valid_target(&rule.remote_host) {
        return Err(PortForwardError::InvalidTarget);
    }
    Ok(local)
}

fn valid_target(host: &str) -> bool {
    if let Ok(address) = host.parse::<IpAddr>() {
        let address = address.to_canonical();
        return !address.is_unspecified()
            && !address.is_multicast()
            && !matches!(address, IpAddr::V4(ip) if ip.is_broadcast());
    }
    let name = host.strip_suffix('.').unwrap_or(host);
    name.len() <= 253
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

#[derive(Debug, Default)]
pub struct PortForwardRegistry {
    rules: HashMap<String, (PortForwardRule, PortForwardStatus)>,
}

impl PortForwardRegistry {
    /// Registers an inactive rule. Mark it active after the listener starts.
    pub fn register(&mut self, rule: PortForwardRule) -> Result<(), PortForwardError> {
        validate_rule(&rule)?;
        let std::collections::hash_map::Entry::Vacant(entry) = self.rules.entry(rule.id.clone())
        else {
            return Err(PortForwardError::DuplicateId);
        };
        let status = PortForwardStatus {
            id: rule.id.clone(),
            active: false,
            bytes_tx: 0,
            bytes_rx: 0,
            error: None,
        };
        entry.insert((rule, status));
        Ok(())
    }

    pub fn rule(&self, id: &str) -> Option<&PortForwardRule> {
        self.rules.get(id).map(|(rule, _)| rule)
    }

    pub fn status(&self, id: &str) -> Option<&PortForwardStatus> {
        self.rules.get(id).map(|(_, status)| status)
    }

    pub fn activate(&mut self, id: &str) -> Result<(), PortForwardError> {
        let status = self.status_mut(id)?;
        status.active = true;
        status.error = None;
        Ok(())
    }

    pub fn deactivate(&mut self, id: &str, error: Option<String>) -> Result<(), PortForwardError> {
        let status = self.status_mut(id)?;
        status.active = false;
        status.error = error;
        Ok(())
    }

    /// Adds transmitted and received bytes to the rule's lifetime counters.
    pub fn record_bytes(&mut self, id: &str, tx: u64, rx: u64) -> Result<(), PortForwardError> {
        let status = self.status_mut(id)?;
        if !status.active {
            return Err(PortForwardError::InactiveRule);
        }
        status.bytes_tx = status.bytes_tx.saturating_add(tx);
        status.bytes_rx = status.bytes_rx.saturating_add(rx);
        Ok(())
    }

    pub fn remove(&mut self, id: &str) -> Option<PortForwardStatus> {
        self.rules.remove(id).map(|(_, status)| status)
    }

    fn status_mut(&mut self, id: &str) -> Result<&mut PortForwardStatus, PortForwardError> {
        self.rules
            .get_mut(id)
            .map(|(_, status)| status)
            .ok_or(PortForwardError::UnknownRule)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule() -> PortForwardRule {
        PortForwardRule {
            id: "ssh".into(),
            local_bind: "[::1]:2222".into(),
            remote_host: "host.example.".into(),
            remote_port: 22,
        }
    }

    #[test]
    fn blocks_admin_and_zero_ports_on_both_endpoints() {
        for (port, error) in [
            (0, PortForwardError::ZeroPort),
            (47990, PortForwardError::ForbiddenAdminPort),
        ] {
            assert_eq!(
                validate_rule(&PortForwardRule {
                    remote_port: port,
                    ..rule()
                }),
                Err(error)
            );
            assert_eq!(
                validate_rule(&PortForwardRule {
                    local_bind: format!("127.0.0.1:{port}"),
                    ..rule()
                }),
                Err(error)
            );
        }
        assert_eq!(validate_port(47989), Ok(()));
        assert_eq!(validate_port(47991), Ok(()));
    }

    #[test]
    fn validates_bind_target_and_id() {
        assert_eq!(
            validate_rule(&rule()).unwrap(),
            "[::1]:2222".parse().unwrap()
        );
        for host in ["localhost", "192.168.1.1", "::1", "xn--bcher-kva.example"] {
            assert!(
                validate_rule(&PortForwardRule {
                    remote_host: host.into(),
                    ..rule()
                })
                .is_ok()
            );
        }
        for host in [
            "",
            "host:22",
            "https://host",
            "[::1]",
            "a..b",
            "-host",
            "0.0.0.0",
            "ff02::1",
            "255.255.255.255",
        ] {
            assert_eq!(
                validate_rule(&PortForwardRule {
                    remote_host: host.into(),
                    ..rule()
                }),
                Err(PortForwardError::InvalidTarget)
            );
        }
        assert_eq!(
            validate_rule(&PortForwardRule {
                local_bind: "localhost:2222".into(),
                ..rule()
            }),
            Err(PortForwardError::InvalidBind)
        );
        assert_eq!(
            validate_rule(&PortForwardRule {
                id: " ".into(),
                ..rule()
            }),
            Err(PortForwardError::InvalidId)
        );
    }

    #[test]
    fn tracks_activation_errors_removal_and_saturating_counters() {
        let mut registry = PortForwardRegistry::default();
        assert_eq!(
            registry.register(PortForwardRule {
                remote_port: 47990,
                ..rule()
            }),
            Err(PortForwardError::ForbiddenAdminPort)
        );
        assert!(registry.status("ssh").is_none());
        registry.register(rule()).unwrap();
        assert_eq!(registry.rule("ssh"), Some(&rule()));
        assert_eq!(
            registry.register(rule()),
            Err(PortForwardError::DuplicateId)
        );
        assert_eq!(
            registry.record_bytes("ssh", 9, 9),
            Err(PortForwardError::InactiveRule)
        );
        registry.activate("ssh").unwrap();
        registry.record_bytes("ssh", u64::MAX, 2).unwrap();
        registry.record_bytes("ssh", 1, 3).unwrap();
        registry
            .deactivate("ssh", Some("listener closed".into()))
            .unwrap();
        assert_eq!(
            registry.status("ssh").unwrap().error.as_deref(),
            Some("listener closed")
        );
        registry.activate("ssh").unwrap();
        assert_eq!(
            registry.remove("ssh"),
            Some(PortForwardStatus {
                id: "ssh".into(),
                active: true,
                bytes_tx: u64::MAX,
                bytes_rx: 5,
                error: None,
            })
        );
        assert_eq!(registry.activate("ssh"), Err(PortForwardError::UnknownRule));
    }
}
