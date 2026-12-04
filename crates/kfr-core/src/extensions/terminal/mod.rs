//! Session state and cross-platform real PTY for an authorized Sidecar terminal.

pub mod pty;

use std::collections::BTreeMap;

use kfr_protocol::extensions::sidecar::{TerminalExit, TerminalOpenRequest, TerminalResize};
use thiserror::Error;

pub const KFR_IN_MUX_ENV: &str = "KFR_IN_MUX";

#[derive(Debug, Error, PartialEq, Eq)]
pub enum TerminalError {
    #[error("already inside a KFR terminal; set allow_nested to open another")]
    NestedTerminal,
    #[error("terminal rows and columns must each be in 1..=512")]
    InvalidDimensions,
    #[error("terminal is closing or has exited")]
    NotOpen,
}

/// Any inherited marker counts as nesting, including an empty value.
pub fn check_nesting_guard(
    env_value: Option<&str>,
    allow_nested: bool,
) -> Result<(), TerminalError> {
    if env_value.is_some() && !allow_nested {
        return Err(TerminalError::NestedTerminal);
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalState {
    Open,
    Closing,
    Exited(TerminalExit),
}

#[derive(Debug)]
pub struct TerminalSession {
    session_id: String,
    dimensions: TerminalResize,
    state: TerminalState,
}

impl TerminalSession {
    pub fn open(
        request: TerminalOpenRequest,
        env_value: Option<&str>,
    ) -> Result<Self, TerminalError> {
        check_nesting_guard(env_value, request.allow_nested)?;
        let dimensions = TerminalResize {
            cols: request.cols,
            rows: request.rows,
        };
        validate_dimensions(dimensions)?;
        Ok(Self {
            session_id: request.session_id,
            dimensions,
            state: TerminalState::Open,
        })
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn dimensions(&self) -> TerminalResize {
        self.dimensions
    }

    pub fn state(&self) -> TerminalState {
        self.state
    }

    /// Apply these overrides to the child environment, after inherited variables.
    pub fn env(&self) -> BTreeMap<&'static str, &'static str> {
        BTreeMap::from([(KFR_IN_MUX_ENV, "1")])
    }

    pub fn resize(&mut self, dimensions: TerminalResize) -> Result<(), TerminalError> {
        if self.state != TerminalState::Open {
            return Err(TerminalError::NotOpen);
        }
        validate_dimensions(dimensions)?;
        self.dimensions = dimensions;
        Ok(())
    }

    /// Returns true on the first close request, while the child still needs to exit.
    pub fn close(&mut self) -> bool {
        if self.state != TerminalState::Open {
            return false;
        }
        self.state = TerminalState::Closing;
        true
    }

    /// Records the first exit, whether spontaneous or following a close request.
    pub fn exit(&mut self, exit: TerminalExit) -> bool {
        if matches!(self.state, TerminalState::Exited(_)) {
            return false;
        }
        self.state = TerminalState::Exited(exit);
        true
    }
}

fn validate_dimensions(dimensions: TerminalResize) -> Result<(), TerminalError> {
    if !(1..=512).contains(&dimensions.cols) || !(1..=512).contains(&dimensions.rows) {
        return Err(TerminalError::InvalidDimensions);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(cols: u16, rows: u16, allow_nested: bool) -> TerminalOpenRequest {
        TerminalOpenRequest {
            session_id: "terminal-1".into(),
            cols,
            rows,
            allow_nested,
        }
    }

    #[test]
    fn nested_launch_requires_explicit_opt_in_and_reinstates_the_marker() {
        assert_eq!(check_nesting_guard(None, false), Ok(()));
        for marker in ["1", "0", ""] {
            assert_eq!(
                check_nesting_guard(Some(marker), false),
                Err(TerminalError::NestedTerminal)
            );
            let session = TerminalSession::open(request(80, 24, true), Some(marker)).unwrap();
            assert_eq!(session.env(), BTreeMap::from([("KFR_IN_MUX", "1")]));
        }
        assert!(matches!(
            TerminalSession::open(request(80, 24, false), Some("1")),
            Err(TerminalError::NestedTerminal)
        ));
    }

    #[test]
    fn validates_open_and_resize_and_records_only_one_exit() {
        let mut session = TerminalSession::open(request(1, 512, false), None).unwrap();
        assert_eq!(session.session_id(), "terminal-1");
        assert_eq!(session.state(), TerminalState::Open);
        for (cols, rows) in [(0, 1), (1, 0), (513, 1), (1, 513)] {
            assert!(matches!(
                TerminalSession::open(request(cols, rows, false), None),
                Err(TerminalError::InvalidDimensions)
            ));
            assert_eq!(
                session.resize(TerminalResize { cols, rows }),
                Err(TerminalError::InvalidDimensions)
            );
        }
        assert_eq!(session.dimensions(), TerminalResize { cols: 1, rows: 512 });
        let size = TerminalResize { cols: 512, rows: 1 };
        assert_eq!(session.resize(size), Ok(()));
        assert_eq!(session.dimensions(), size);
        assert!(session.close());
        assert!(!session.close());
        assert_eq!(session.state(), TerminalState::Closing);
        assert_eq!(session.resize(size), Err(TerminalError::NotOpen));
        let exit = TerminalExit { code: -15 };
        assert!(session.exit(exit));
        assert!(!session.exit(TerminalExit { code: 0 }));
        assert!(!session.close());
        assert_eq!(session.resize(size), Err(TerminalError::NotOpen));
        assert_eq!(session.state(), TerminalState::Exited(exit));
    }

    #[test]
    fn child_may_exit_while_open() {
        let mut session = TerminalSession::open(request(80, 24, false), None).unwrap();
        let exit = TerminalExit { code: 0 };
        assert!(session.exit(exit));
        assert_eq!(session.state(), TerminalState::Exited(exit));
    }
}
