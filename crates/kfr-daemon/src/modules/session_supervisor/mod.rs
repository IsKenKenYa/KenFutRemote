//! Host instance leases and MCP input arbitration.

use std::time::{Duration, Instant};

use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceIdentity {
    /// Unique to the running process, including across process ID reuse.
    pub instance_id: String,
    pub session_id: u32,
    pub elevated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArbitrationResult {
    Accepted,
    Rejected(RejectReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectReason {
    AlreadyActive,
    ElevationMismatch,
    SessionConflict,
}

#[derive(Debug)]
pub struct SessionSupervisor {
    lease_timeout: Duration,
    active: Option<InstanceLease>,
}

#[derive(Debug)]
struct InstanceLease {
    identity: InstanceIdentity,
    last_heartbeat: Instant,
}

impl SessionSupervisor {
    pub fn new(lease_timeout: Duration) -> Self {
        Self {
            lease_timeout,
            active: None,
        }
    }

    pub fn identify(&mut self, identity: InstanceIdentity, now: Instant) -> ArbitrationResult {
        if let Some(active) = self.active_instance(now) {
            if *active == identity {
                return ArbitrationResult::Accepted;
            }
            let reason = if active.elevated != identity.elevated {
                RejectReason::ElevationMismatch
            } else if active.session_id != identity.session_id {
                RejectReason::SessionConflict
            } else {
                RejectReason::AlreadyActive
            };
            return ArbitrationResult::Rejected(reason);
        }
        self.active = Some(InstanceLease {
            identity,
            last_heartbeat: now,
        });
        ArbitrationResult::Accepted
    }

    /// Only the current owner can renew a live lease.
    pub fn heartbeat(&mut self, identity: &InstanceIdentity, now: Instant) -> bool {
        self.expire_lease(now);
        let Some(lease) = &mut self.active else {
            return false;
        };
        if &lease.identity != identity {
            return false;
        }
        lease.last_heartbeat = lease.last_heartbeat.max(now);
        true
    }

    pub fn active_instance(&mut self, now: Instant) -> Option<&InstanceIdentity> {
        self.expire_lease(now);
        self.active.as_ref().map(|lease| &lease.identity)
    }

    fn expire_lease(&mut self, now: Instant) {
        if self.active.as_ref().is_some_and(|lease| {
            now.saturating_duration_since(lease.last_heartbeat) >= self.lease_timeout
        }) {
            self.active = None;
        }
    }
}

#[derive(Debug, Default)]
pub struct McpObserveGuard {
    generation_id: u64,
    human_override_active: bool,
    observation_valid: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpObservation {
    pub generation_id: u64,
    pub human_override_active: bool,
}

#[derive(Debug, Clone, Copy, Error, PartialEq, Eq)]
pub enum McpActionError {
    #[error("agent control is paused by human input")]
    HumanOverrideActive,
    #[error("agent action requires a fresh observation")]
    StaleGeneration,
}

impl McpObserveGuard {
    /// Publish a generation for the current desktop snapshot.
    pub fn observe(&mut self) -> McpObservation {
        self.generation_id = self
            .generation_id
            .checked_add(1)
            .expect("MCP generation exhausted");
        self.observation_valid = !self.human_override_active;
        McpObservation {
            generation_id: self.generation_id,
            human_override_active: self.human_override_active,
        }
    }

    pub fn on_human_input(&mut self) {
        self.human_override_active = true;
        self.observation_valid = false;
    }

    /// Re-enable agent control. The next action still needs a new observation.
    pub fn resume_agent_control(&mut self) {
        self.human_override_active = false;
    }

    /// The input dispatcher must serialize this check and action dispatch with
    /// human input and observation updates.
    pub fn verify_action_generation(&self, expected_gen: u64) -> Result<(), McpActionError> {
        if self.human_override_active {
            return Err(McpActionError::HumanOverrideActive);
        }
        if !self.observation_valid || self.generation_id != expected_gen {
            return Err(McpActionError::StaleGeneration);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(id: &str, session_id: u32, elevated: bool) -> InstanceIdentity {
        InstanceIdentity {
            instance_id: id.into(),
            session_id,
            elevated,
        }
    }

    #[test]
    fn active_owner_blocks_conflicting_instances() {
        let now = Instant::now();
        let mut supervisor = SessionSupervisor::new(Duration::from_secs(5));
        let owner = identity("owner", 1, true);
        for instance in [owner.clone(), owner.clone()] {
            assert_eq!(
                supervisor.identify(instance, now),
                ArbitrationResult::Accepted
            );
        }
        for (instance, reason) in [
            (identity("other", 1, true), RejectReason::AlreadyActive),
            (identity("other", 1, false), RejectReason::ElevationMismatch),
            (identity("other", 2, true), RejectReason::SessionConflict),
        ] {
            assert_eq!(
                supervisor.identify(instance, now),
                ArbitrationResult::Rejected(reason)
            );
        }
        assert_eq!(supervisor.active_instance(now), Some(&owner));
    }

    #[test]
    fn only_owner_heartbeats_extend_an_unexpired_lease() {
        let start = Instant::now();
        let mut supervisor = SessionSupervisor::new(Duration::from_secs(5));
        let owner = identity("owner", 1, true);
        let next = identity("next", 2, false);
        assert_eq!(
            supervisor.identify(owner.clone(), start),
            ArbitrationResult::Accepted
        );
        assert!(supervisor.heartbeat(&owner, start + Duration::from_secs(4)));
        let before_expiry = start + Duration::from_secs(8);
        assert!(!supervisor.heartbeat(&next, before_expiry));
        assert_eq!(supervisor.active_instance(before_expiry), Some(&owner));

        let expiry = start + Duration::from_secs(9);
        assert!(!supervisor.heartbeat(&owner, expiry));
        assert!(supervisor.active_instance(expiry).is_none());
        assert_eq!(
            supervisor.identify(next.clone(), expiry),
            ArbitrationResult::Accepted
        );
        assert!(!supervisor.heartbeat(&owner, expiry));
        assert_eq!(supervisor.active_instance(expiry), Some(&next));
    }

    #[test]
    fn human_takeover_requires_explicit_resume_and_a_fresh_frame() {
        use McpActionError::{HumanOverrideActive, StaleGeneration};

        let mut guard = McpObserveGuard::default();
        assert_eq!(guard.verify_action_generation(0), Err(StaleGeneration));
        let first = guard.observe();
        let latest = guard.observe();
        assert!(latest.generation_id > first.generation_id);
        assert_eq!(
            guard.verify_action_generation(first.generation_id),
            Err(StaleGeneration)
        );
        assert_eq!(guard.verify_action_generation(latest.generation_id), Ok(()));

        guard.on_human_input();
        assert_eq!(
            guard.verify_action_generation(latest.generation_id),
            Err(HumanOverrideActive)
        );
        let paused = guard.observe();
        assert!(paused.human_override_active);
        assert!(paused.generation_id > latest.generation_id);
        assert_eq!(
            guard.verify_action_generation(paused.generation_id),
            Err(HumanOverrideActive)
        );

        guard.resume_agent_control();
        assert_eq!(
            guard.verify_action_generation(paused.generation_id),
            Err(StaleGeneration)
        );
        let resumed = guard.observe();
        assert!(!resumed.human_override_active);
        assert!(resumed.generation_id > paused.generation_id);
        assert_eq!(
            guard.verify_action_generation(resumed.generation_id),
            Ok(())
        );
    }
}
