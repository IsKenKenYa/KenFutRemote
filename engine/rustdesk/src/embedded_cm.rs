use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Arc, Mutex},
};

use hbb_common::tokio::sync::mpsc::UnboundedSender;

use crate::ipc::Data;

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) async fn serve_files(
    mut receiver: hbb_common::tokio::sync::mpsc::UnboundedReceiver<Data>,
    sender: UnboundedSender<Data>,
    conn_id: i32,
) {
    use std::time::Duration;

    use hbb_common::tokio::{self, time};

    use crate::ui_cm_interface::{handle_fs, handle_read_jobs_tick};

    let mut writes = Vec::new();
    let mut reads = Vec::new();
    let mut timer = time::interval(Duration::from_millis(5));
    timer.set_missed_tick_behavior(time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            message = receiver.recv() => match message {
                Some(Data::FS(operation)) => {
                    handle_fs(operation, &mut writes, &mut reads, &sender, None, conn_id).await;
                }
                Some(Data::Close | Data::Disconnected) | None => break,
                _ => {}
            },
            _ = timer.tick(), if !reads.is_empty() => {
                if let Err(error) = handle_read_jobs_tick(&mut reads, &sender, conn_id).await {
                    hbb_common::log::trace!("Embedded file service stopped: {error}");
                    break;
                }
            }
        }
    }
}

static MANAGER: Mutex<Option<Arc<Manager>>> = Mutex::new(None);
static SAME_ACCOUNT_SECRET: Mutex<Option<String>> = Mutex::new(None);

pub fn set_same_account_secret(secret: Option<String>) {
    *SAME_ACCOUNT_SECRET.lock().unwrap() = secret.filter(|s| !s.is_empty());
}

pub fn same_account_secret() -> Option<String> {
    SAME_ACCOUNT_SECRET.lock().unwrap().clone()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IncomingControl {
    Accept,
    Reject,
    Disconnect,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IncomingEventKind {
    Request,
    Connected,
    Closed,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IncomingEvent {
    pub kind: IncomingEventKind,
    pub conn_id: u32,
    pub peer_id: String,
    pub name: String,
    pub ip: IpAddr,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IncomingControlError {
    Unavailable,
    InvalidConnection,
}

struct Manager {
    hook: Box<dyn Fn(IncomingEvent) + Send + Sync>,
    connections: Mutex<Option<HashMap<u32, Entry>>>,
}

struct Entry {
    peer: IncomingEvent,
    sender: UnboundedSender<Data>,
    phase: Phase,
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Pending,
    Accepting,
    Authorizing,
    Inactive,
    Connected,
    Closing,
}

/// Installs the host event callback. The callback runs on a connection task.
pub fn set_hook(hook: impl Fn(IncomingEvent) + Send + Sync + 'static) {
    let previous = MANAGER.lock().unwrap().replace(Arc::new(Manager {
        hook: Box::new(hook),
        connections: Mutex::new(Some(HashMap::new())),
    }));
    close_all(previous);
}

pub fn clear_hook() {
    let previous = MANAGER.lock().unwrap().take();
    close_all(previous);
}

pub fn control(conn_id: u32, command: IncomingControl) -> Result<(), IncomingControlError> {
    use IncomingControlError::{InvalidConnection, Unavailable};

    let manager = MANAGER.lock().unwrap().clone().ok_or(Unavailable)?;
    let mut connections = manager.connections.lock().unwrap();
    let entry = connections
        .as_mut()
        .ok_or(Unavailable)?
        .get_mut(&conn_id)
        .ok_or(InvalidConnection)?;
    let (message, next_phase) = match (command, entry.phase) {
        (IncomingControl::Accept, Phase::Pending) => (Data::Authorize, Phase::Accepting),
        (IncomingControl::Reject, Phase::Pending | Phase::Accepting | Phase::Inactive) => {
            (Data::Close, Phase::Closing)
        }
        (IncomingControl::Disconnect, Phase::Connected) => (Data::Close, Phase::Closing),
        _ => return Err(InvalidConnection),
    };
    entry.sender.send(message).map_err(|_| InvalidConnection)?;
    entry.phase = next_phase;
    Ok(())
}

fn close_all(manager: Option<Arc<Manager>>) {
    if let Some(manager) = manager {
        let connections = manager.connections.lock().unwrap().take();
        for entry in connections.into_iter().flat_map(HashMap::into_values) {
            // 接收方可能已经退出。
            entry.sender.send(Data::Close).ok();
        }
    }
}

pub(crate) struct Route {
    manager: Option<Arc<Manager>>,
    conn_id: u32,
    ip: IpAddr,
    sender: UnboundedSender<Data>,
}

impl Route {
    pub(crate) fn new(conn_id: i32, ip: IpAddr, sender: UnboundedSender<Data>) -> Self {
        Self {
            manager: MANAGER.lock().unwrap().clone(),
            conn_id: conn_id as u32,
            ip,
            sender,
        }
    }

    pub(crate) fn reset_request(&self) {
        self.with_entry(|entry| {
            if matches!(entry.phase, Phase::Pending | Phase::Accepting) {
                entry.phase = Phase::Inactive;
            }
        });
    }

    pub(crate) fn claim_accept(&self) -> bool {
        self.with_entry(|entry| {
            if entry.phase == Phase::Accepting {
                entry.phase = Phase::Authorizing;
                true
            } else {
                false
            }
        })
        .unwrap_or(false)
    }

    pub(crate) fn report(&self, kind: IncomingEventKind, peer_id: String, name: String) {
        let Some(manager) = &self.manager else {
            return;
        };
        let peer = IncomingEvent {
            kind,
            conn_id: self.conn_id,
            peer_id,
            name,
            ip: self.ip,
        };
        {
            let mut connections = manager.connections.lock().unwrap();
            let Some(connections) = connections.as_mut() else {
                self.sender.send(Data::Close).ok();
                return;
            };
            if connections.get(&self.conn_id).is_some_and(|entry| {
                entry.phase == Phase::Closing
                    || (entry.phase == Phase::Connected && kind == IncomingEventKind::Connected)
            }) {
                return;
            }
            connections.insert(
                self.conn_id,
                Entry {
                    peer: peer.clone(),
                    sender: self.sender.clone(),
                    phase: if kind == IncomingEventKind::Connected {
                        Phase::Connected
                    } else {
                        Phase::Pending
                    },
                },
            );
        }
        (manager.hook)(peer);
    }

    fn with_entry<T>(&self, action: impl FnOnce(&mut Entry) -> T) -> Option<T> {
        self.manager
            .as_ref()?
            .connections
            .lock()
            .unwrap()
            .as_mut()?
            .get_mut(&self.conn_id)
            .map(action)
    }
}

impl Drop for Route {
    fn drop(&mut self) {
        let Some(manager) = &self.manager else {
            return;
        };
        let entry = manager
            .connections
            .lock()
            .unwrap()
            .as_mut()
            .and_then(|connections| connections.remove(&self.conn_id));
        if let Some(entry) = entry {
            (manager.hook)(IncomingEvent {
                kind: IncomingEventKind::Closed,
                ..entry.peer
            });
        }
    }
}

#[cfg(all(test, not(any(target_os = "android", target_os = "ios"))))]
mod tests;
