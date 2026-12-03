//! Transactional activation and restoration of host display and audio state.

pub mod controller;
pub mod windows_backend;

use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

use thiserror::Error;

pub use controller::{
    PrivacyBackendError, PrivacyCapabilities, PrivacyPlatformOps, PrivacyRecoveryTrigger,
    PrivacyScreenController, PrivacyStatus, WindowsPrivacyMethod,
};

use super::virtual_display::{DisplayMode, VirtualDisplay};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplaySnapshot {
    pub privacy_screen: bool,
    pub physical_mode: DisplayMode,
    pub audio_muted: bool,
    /// Existing mode for the requested virtual display ID, if attached.
    pub virtual_mode: Option<DisplayMode>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DisplayProfile {
    pub privacy_screen: Option<bool>,
    pub physical_mode: Option<DisplayMode>,
    pub audio_muted: Option<bool>,
    pub virtual_display: Option<VirtualDisplay>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayChange {
    PrivacyScreen(bool),
    PhysicalMode(DisplayMode),
    AudioMuted(bool),
    /// Set or attach a mode, or detach the virtual display with `None`.
    VirtualMode {
        id: u32,
        mode: Option<DisplayMode>,
    },
}

pub trait DisplayBackend {
    type Error;

    fn snapshot(&mut self, virtual_display_id: Option<u32>)
    -> Result<DisplaySnapshot, Self::Error>;

    /// Set the requested state. Setting a value already in effect must
    /// succeed. The transaction may restore a setting after partial failure.
    fn apply(&mut self, change: DisplayChange) -> Result<(), Self::Error>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreState {
    Idle,
    Active,
    RestorePending,
}

#[derive(Debug, Error)]
pub enum RestoreError<E> {
    #[error("restoration failed for {change:?}")]
    Backend { change: DisplayChange, error: E },
    #[error("backend panicked while restoring {0:?}")]
    Panicked(DisplayChange),
}

#[derive(Debug, Error)]
pub enum ActivationError<E> {
    #[error("display transaction is already active or has pending restoration")]
    Busy,
    #[error("could not snapshot host display settings")]
    Snapshot(E),
    #[error("could not apply {change:?}")]
    Apply {
        change: DisplayChange,
        error: E,
        rollback_errors: Vec<RestoreError<E>>,
    },
}

/// Owns the undo log for a host display session. The daemon must keep a
/// single transaction for the display and call `restore` on disconnect,
/// screen lock, or secure desktop timeout. Drop also restores during unwind.
pub struct DisplayTransaction<'a, B: DisplayBackend> {
    backend: &'a mut B,
    undo: Vec<DisplayChange>,
    active: bool,
}

impl<'a, B: DisplayBackend> DisplayTransaction<'a, B> {
    pub fn new(backend: &'a mut B) -> Self {
        Self {
            backend,
            undo: Vec::new(),
            active: false,
        }
    }

    pub fn state(&self) -> RestoreState {
        if self.active {
            RestoreState::Active
        } else if self.undo.is_empty() {
            RestoreState::Idle
        } else {
            RestoreState::RestorePending
        }
    }

    pub fn activate(&mut self, profile: DisplayProfile) -> Result<(), ActivationError<B::Error>> {
        if self.state() != RestoreState::Idle {
            return Err(ActivationError::Busy);
        }
        let original = self
            .backend
            .snapshot(profile.virtual_display.map(|display| display.id))
            .map_err(ActivationError::Snapshot)?;
        // Prepare the stream's display and audio before masking the physical
        // screen. Rollback removes the mask first.
        let changes = [
            profile.virtual_display.map(|display| {
                (
                    DisplayChange::VirtualMode {
                        id: display.id,
                        mode: Some(display.mode),
                    },
                    DisplayChange::VirtualMode {
                        id: display.id,
                        mode: original.virtual_mode,
                    },
                )
            }),
            profile.physical_mode.map(|mode| {
                (
                    DisplayChange::PhysicalMode(mode),
                    DisplayChange::PhysicalMode(original.physical_mode),
                )
            }),
            profile.audio_muted.map(|muted| {
                (
                    DisplayChange::AudioMuted(muted),
                    DisplayChange::AudioMuted(original.audio_muted),
                )
            }),
            profile.privacy_screen.map(|enabled| {
                (
                    DisplayChange::PrivacyScreen(enabled),
                    DisplayChange::PrivacyScreen(original.privacy_screen),
                )
            }),
        ];

        let activation = catch_unwind(AssertUnwindSafe(|| {
            for (change, undo) in changes.into_iter().flatten() {
                if change == undo {
                    continue;
                }
                // Record the undo before any backend operation can take effect.
                self.undo.push(undo);
                self.backend
                    .apply(change)
                    .map_err(|error| (change, error))?;
            }
            Ok(())
        }));
        match activation {
            Ok(Ok(())) => {
                self.active = true;
                Ok(())
            }
            Ok(Err((change, error))) => {
                let rollback_errors = self.restore();
                Err(ActivationError::Apply {
                    change,
                    error,
                    rollback_errors,
                })
            }
            Err(panic) => {
                self.restore();
                resume_unwind(panic)
            }
        }
    }

    /// Restores the original state in reverse application order. Every undo
    /// is attempted even when another fails. Call again to retry only failures.
    pub fn restore(&mut self) -> Vec<RestoreError<B::Error>> {
        self.active = false;
        let mut failures = Vec::new();
        let mut pending = std::mem::take(&mut self.undo);
        while let Some(change) = pending.pop() {
            let error = match catch_unwind(AssertUnwindSafe(|| self.backend.apply(change))) {
                Ok(Ok(())) => continue,
                Ok(Err(error)) => RestoreError::Backend { change, error },
                Err(_) => RestoreError::Panicked(change),
            };
            self.undo.push(change);
            failures.push(error);
        }
        self.undo.reverse();
        failures
    }
}

impl<B: DisplayBackend> Drop for DisplayTransaction<'_, B> {
    fn drop(&mut self) {
        self.restore();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DISPLAY_ID: u32 = 34;

    struct Backend {
        state: DisplaySnapshot,
        calls: Vec<DisplayChange>,
        snapshot_error: bool,
        fail_before: Option<usize>,
        fail_after: Option<usize>,
        panic_after: Option<usize>,
    }

    impl Backend {
        fn new() -> Self {
            Self {
                state: original(),
                calls: vec![],
                snapshot_error: false,
                fail_before: None,
                fail_after: None,
                panic_after: None,
            }
        }
    }

    impl DisplayBackend for Backend {
        type Error = &'static str;

        fn snapshot(
            &mut self,
            virtual_display_id: Option<u32>,
        ) -> Result<DisplaySnapshot, Self::Error> {
            assert!(virtual_display_id.is_none() || virtual_display_id == Some(DISPLAY_ID));
            if self.snapshot_error {
                return Err("snapshot failed");
            }
            Ok(self.state)
        }

        fn apply(&mut self, change: DisplayChange) -> Result<(), Self::Error> {
            self.calls.push(change);
            let index = self.calls.len() - 1;
            if self.fail_before == Some(index) {
                return Err("could not set value");
            }
            match change {
                DisplayChange::PrivacyScreen(enabled) => self.state.privacy_screen = enabled,
                DisplayChange::PhysicalMode(mode) => self.state.physical_mode = mode,
                DisplayChange::AudioMuted(muted) => self.state.audio_muted = muted,
                DisplayChange::VirtualMode { id, mode } => {
                    assert_eq!(id, DISPLAY_ID);
                    self.state.virtual_mode = mode;
                }
            }
            assert_ne!(
                self.panic_after,
                Some(index),
                "backend panic after side effect"
            );
            if self.fail_after == Some(index) {
                return Err("failed after side effect");
            }
            Ok(())
        }
    }

    fn original() -> DisplaySnapshot {
        DisplaySnapshot {
            privacy_screen: false,
            physical_mode: DisplayMode::new(1920, 1080, 60_000).unwrap(),
            audio_muted: false,
            virtual_mode: None,
        }
    }

    fn profile() -> DisplayProfile {
        DisplayProfile {
            privacy_screen: Some(true),
            physical_mode: DisplayMode::new(2560, 1440, 120_000),
            audio_muted: Some(true),
            virtual_display: Some(VirtualDisplay {
                id: DISPLAY_ID,
                mode: DisplayMode::new(3840, 2160, 240_000).unwrap(),
            }),
        }
    }

    fn restoration() -> [DisplayChange; 4] {
        [
            DisplayChange::PrivacyScreen(false),
            DisplayChange::AudioMuted(false),
            DisplayChange::PhysicalMode(original().physical_mode),
            DisplayChange::VirtualMode {
                id: DISPLAY_ID,
                mode: None,
            },
        ]
    }

    #[test]
    fn disconnect_and_lock_restore_in_reverse_order_and_are_idempotent() {
        let mut backend = Backend::new();
        let mut session = DisplayTransaction::new(&mut backend);
        assert_eq!(session.state(), RestoreState::Idle);
        session.activate(profile()).unwrap();
        assert_eq!(session.state(), RestoreState::Active);
        assert!(matches!(
            session.activate(profile()),
            Err(ActivationError::Busy)
        ));
        assert!(session.backend.state.privacy_screen);
        assert!(session.backend.state.audio_muted);
        assert!(session.restore().is_empty());
        assert_eq!(session.state(), RestoreState::Idle);
        assert_eq!(session.backend.state, original());
        assert_eq!(&session.backend.calls[4..], &restoration());
        assert!(session.restore().is_empty());
        assert_eq!(session.backend.calls.len(), 8);

        session.activate(profile()).unwrap();
        assert!(session.restore().is_empty());
        assert_eq!(&session.backend.calls[12..], &restoration());
    }

    #[test]
    fn rollback_restores_even_the_operation_that_partially_failed() {
        let mut backend = Backend::new();
        backend.fail_after = Some(2);
        let mut session = DisplayTransaction::new(&mut backend);
        assert!(matches!(
            session.activate(profile()),
            Err(ActivationError::Apply {
                change: DisplayChange::AudioMuted(true),
                error: "failed after side effect",
                rollback_errors,
            }) if rollback_errors.is_empty()
        ));
        assert_eq!(session.state(), RestoreState::Idle);
        assert_eq!(session.backend.state, original());
        assert_eq!(&session.backend.calls[3..], &restoration()[1..]);
    }

    #[test]
    fn cleanup_continues_after_errors_and_panics_then_retries_failed_steps() {
        let mut backend = Backend::new();
        backend.fail_before = Some(4);
        backend.panic_after = Some(5);
        let mut session = DisplayTransaction::new(&mut backend);
        session.activate(profile()).unwrap();
        let failures = session.restore();
        assert!(matches!(
            failures.as_slice(),
            [
                RestoreError::Backend {
                    change: DisplayChange::PrivacyScreen(false),
                    ..
                },
                RestoreError::Panicked(DisplayChange::AudioMuted(false)),
            ],
        ));
        assert_eq!(session.state(), RestoreState::RestorePending);
        assert!(matches!(
            session.activate(profile()),
            Err(ActivationError::Busy)
        ));
        assert_eq!(&session.backend.calls[4..], &restoration());
        assert!(session.restore().is_empty());
        assert_eq!(&session.backend.calls[8..], &restoration()[..2]);
        assert_eq!(session.backend.state, original());
        assert_eq!(session.state(), RestoreState::Idle);
    }

    #[test]
    fn panic_during_activation_rolls_back_before_unwinding() {
        let mut backend = Backend::new();
        backend.panic_after = Some(3);
        let mut session = DisplayTransaction::new(&mut backend);
        let result = catch_unwind(AssertUnwindSafe(|| session.activate(profile())));
        assert!(result.is_err());
        assert_eq!(session.state(), RestoreState::Idle);
        assert_eq!(session.backend.state, original());
        assert_eq!(&session.backend.calls[4..], &restoration());
    }

    #[test]
    fn panic_during_streaming_restores_preexisting_virtual_display() {
        let mut backend = Backend::new();
        backend.state.virtual_mode = DisplayMode::new(1024, 768, 60_000);
        let starting_state = backend.state;
        let result = catch_unwind(AssertUnwindSafe(|| {
            let mut session = DisplayTransaction::new(&mut backend);
            session.activate(profile()).unwrap();
            panic!("session panic");
        }));
        assert!(result.is_err());
        assert_eq!(backend.state, starting_state);
        assert_eq!(&backend.calls[4..7], &restoration()[..3]);
        assert_eq!(
            backend.calls[7],
            DisplayChange::VirtualMode {
                id: DISPLAY_ID,
                mode: starting_state.virtual_mode
            }
        );
    }

    #[test]
    fn failed_snapshots_and_unchanged_settings_leave_the_backend_untouched() {
        let mut backend = Backend::new();
        backend.snapshot_error = true;
        let mut session = DisplayTransaction::new(&mut backend);
        assert!(matches!(
            session.activate(profile()),
            Err(ActivationError::Snapshot("snapshot failed"))
        ));
        assert_eq!(session.state(), RestoreState::Idle);
        session.backend.snapshot_error = false;
        session
            .activate(DisplayProfile {
                privacy_screen: Some(false),
                ..Default::default()
            })
            .unwrap();
        assert!(session.restore().is_empty());
        assert!(session.backend.calls.is_empty());
    }
}
