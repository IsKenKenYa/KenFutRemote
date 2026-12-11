use std::{
    path::Path,
    process::{Command, Output},
};

use super::{Action, State, Status};

pub const MACOS_AGENT_LABEL: &str = "com.iskenkenya.kfremote.server";
pub const MACOS_AGENT_PLIST: &str = "/Library/LaunchAgents/com.iskenkenya.kfremote.server.plist";
const BACKEND: &str = "macos_launchd";

pub(super) fn status() -> Result<Status, String> {
    let (_, target) = job();
    let state = query(&target)?;
    Ok(Status::new(
        match state {
            Some(state) => state,
            None if installed()? => State::Stopped,
            None => State::NotInstalled,
        },
        BACKEND,
    ))
}

pub(super) fn control(action: Action) -> Result<State, String> {
    let (domain, target) = job();
    let current = query(&target)?;
    if current.is_none() && !installed()? {
        return Err("Install the KenFutRemote LaunchAgent before controlling the service".into());
    }
    match (action, current) {
        (Action::Stop, Some(_)) => run(&["bootout", &target])?,
        (Action::Stop, None) | (Action::Start, Some(State::Running | State::Starting)) => {}
        (Action::Start | Action::Restart, None) => run(&["bootstrap", &domain, MACOS_AGENT_PLIST])?,
        (Action::Start, Some(_)) => run(&["kickstart", &target])?,
        (Action::Restart, Some(_)) => run(&["kickstart", "-k", &target])?,
        (Action::ReloadConfig, _) => {
            return Err("Use the service IPC to reload configuration".into());
        }
    }
    Ok(status()?.state)
}

fn job() -> (String, String) {
    let uid = unsafe { hbb_common::libc::geteuid() };
    let domain = format!("gui/{uid}");
    let target = format!("{domain}/{MACOS_AGENT_LABEL}");
    (domain, target)
}

fn installed() -> Result<bool, String> {
    Path::new(MACOS_AGENT_PLIST)
        .try_exists()
        .map_err(|error| format!("Could not inspect the KenFutRemote LaunchAgent plist: {error}"))
}

fn query(target: &str) -> Result<Option<State>, String> {
    let output = launchctl(&["print", target])?;
    if output.status.success() {
        return Ok(Some(parse_state(&String::from_utf8_lossy(&output.stdout))));
    }
    let error = String::from_utf8_lossy(&output.stderr);
    if error.contains("Could not find service") || error.contains("Could not find domain") {
        Ok(None)
    } else {
        Err(format!(
            "launchctl print failed ({}): {}",
            output.status,
            error.trim()
        ))
    }
}

fn parse_state(output: &str) -> State {
    // launchctl 使用两层缩进输出嵌套状态，只有顶层 state 表示作业本身。
    match output
        .lines()
        .find_map(|line| line.strip_prefix("\tstate = "))
    {
        Some("running") => State::Running,
        Some("spawn scheduled" | "spawned" | "starting") => State::Starting,
        Some("stopping" | "exiting") => State::Stopping,
        Some("waiting" | "not running" | "stopped" | "exited") => State::Stopped,
        _ => State::Unknown,
    }
}

fn launchctl(arguments: &[&str]) -> Result<Output, String> {
    Command::new("/bin/launchctl")
        .env("LC_ALL", "C")
        .args(arguments)
        .output()
        .map_err(|error| format!("Could not run launchctl: {error}"))
}

fn run(arguments: &[&str]) -> Result<(), String> {
    let output = launchctl(arguments)?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "launchctl {} failed ({}): {}",
            arguments[0],
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launchd_job_states_ignore_nested_process_state() {
        assert_eq!(parse_state("job = {\n\tstate = running\n}"), State::Running);
        assert_eq!(
            parse_state("job = {\n\tstate = spawn scheduled\n}"),
            State::Starting
        );
        assert_eq!(
            parse_state("job = {\n\tstate = not running\n\t\tstate = running\n}"),
            State::Stopped
        );
        assert_eq!(
            parse_state("job = {\n\tstate = stopping\n}"),
            State::Stopping
        );
        assert_eq!(
            parse_state("job = {\n\t\tstate = running\n}"),
            State::Unknown
        );
    }
}
