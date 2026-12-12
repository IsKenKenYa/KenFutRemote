mod abi;
mod api;
mod files;
mod rpc;
mod session;

use std::{
    ffi::{CStr, CString, c_char},
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

use serde_json::Value;

use crate::{kfr_rd_free_string, kfr_rd_rpc_call};

fn call(method: &str, parameters: Value) -> Value {
    let method = CString::new(method).unwrap();
    let parameters = CString::new(parameters.to_string()).unwrap();
    take_json(unsafe { kfr_rd_rpc_call(method.as_ptr(), parameters.as_ptr()) })
}

fn take_json(pointer: *mut c_char) -> Value {
    assert!(!pointer.is_null());
    unsafe {
        let result = serde_json::from_slice(CStr::from_ptr(pointer).to_bytes());
        kfr_rd_free_string(pointer);
        result.unwrap()
    }
}

fn wait_event(observed: &Mutex<Vec<Value>>, predicate: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        let events = observed.lock().unwrap();
        if let Some(event) = events.iter().find(|event| predicate(event)) {
            return event.clone();
        }
        assert!(
            Instant::now() < deadline,
            "missing event; received {events:?}"
        );
        drop(events);
        thread::sleep(Duration::from_millis(10));
    }
}
