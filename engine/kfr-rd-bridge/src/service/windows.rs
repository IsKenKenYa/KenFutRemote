use std::{
    thread,
    time::{Duration, Instant},
};

use windows_service::{
    Error,
    service::{Service, ServiceAccess, ServiceState},
    service_manager::{ServiceManager, ServiceManagerAccess},
};

use super::{Action, State, Status};

const NAME: &str = "KenFutRemote";
const BACKEND: &str = "windows_scm";
const STOP_TIMEOUT: Duration = Duration::from_secs(15);
const POLL_INTERVAL: Duration = Duration::from_millis(100);
const SERVICE_DOES_NOT_EXIST: i32 = 1060;

pub(super) fn status() -> Result<Status, String> {
    let state = match open(ServiceAccess::QUERY_STATUS) {
        Ok(service) => query(&service)?,
        Err(Error::Winapi(error)) if error.raw_os_error() == Some(SERVICE_DOES_NOT_EXIST) => {
            State::NotInstalled
        }
        Err(error) => {
            return Err(format!(
                "Could not query KenFutRemote in Windows Services: {}",
                scm_error(error)
            ));
        }
    };
    Ok(Status::new(state, BACKEND))
}

pub(super) fn control(action: Action) -> Result<State, String> {
    let access = match action {
        Action::Start => ServiceAccess::START,
        Action::Stop => ServiceAccess::STOP,
        Action::Restart => ServiceAccess::START | ServiceAccess::STOP,
        Action::ReloadConfig => return Err("Use the service IPC to reload configuration".into()),
    };
    let service = open(access | ServiceAccess::QUERY_STATUS).map_err(|error| {
        format!(
            "Could not open KenFutRemote in Windows Services: {}",
            scm_error(error)
        )
    })?;
    let current = query(&service)?;
    if matches!(action, Action::Stop | Action::Restart)
        && !matches!(current, State::Stopped | State::Stopping)
    {
        service.stop().map_err(|error| {
            format!(
                "Could not stop the KenFutRemote service: {}",
                scm_error(error)
            )
        })?;
    }
    if action == Action::Restart || action == Action::Start && current == State::Stopping {
        let deadline = Instant::now() + STOP_TIMEOUT;
        while query(&service)? != State::Stopped {
            if Instant::now() >= deadline {
                return Err("Timed out waiting for the KenFutRemote service to stop".into());
            }
            thread::sleep(POLL_INTERVAL);
        }
    }
    if action == Action::Restart
        || action == Action::Start && !matches!(current, State::Starting | State::Running)
    {
        service.start::<&str>(&[]).map_err(|error| {
            format!(
                "Could not start the KenFutRemote service: {}",
                scm_error(error)
            )
        })?;
    }
    query(&service)
}

fn open(access: ServiceAccess) -> Result<Service, Error> {
    ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?
        .open_service(NAME, access)
}

fn query(service: &Service) -> Result<State, String> {
    let status = service.query_status().map_err(|error| {
        format!(
            "Could not read KenFutRemote service state: {}",
            scm_error(error)
        )
    })?;
    Ok(match status.current_state {
        ServiceState::Stopped => State::Stopped,
        ServiceState::StartPending | ServiceState::ContinuePending => State::Starting,
        ServiceState::Running => State::Running,
        ServiceState::StopPending => State::Stopping,
        ServiceState::Paused | ServiceState::PausePending => State::Unknown,
    })
}

fn scm_error(error: Error) -> String {
    match error {
        Error::Winapi(error) => error.to_string(),
        error => error.to_string(),
    }
}
