//! Shared C ABI exported by `kfr_core` (`kfr_core.dll` / `libkfr_core.dylib`)
//! so thin native UI shells (`apps/windows` WinUI 3, `apps/macos` SwiftUI) share
//! the exact same Rust `CoreController`, session state machine, MTU packet clamp,
//! GPU policy evaluator, and `kfr_stream.h` interface exchange.

use std::ffi::{CStr, CString, c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::null_mut;
use std::sync::Mutex;

use kfr_protocol::PROTOCOL_VERSION;
use kfr_protocol::auth::DevicePlatform;
use kfr_protocol::signal::TransportTier;
use kfr_protocol::stream::{
    CaptureSettingRequest, ChromaFormat, ConnectOptions, FeatureManifest, VideoCodec,
};
use serde::Serialize;

use crate::diagnostics::redact_secrets;
use crate::extensions::p2p::{PeerCandidate, rank_candidates};
use crate::extensions::port_forward::{PortForwardError, validate_port};
use crate::extensions::telemetry::{FrameLatencyBreakdown, JankCause, classify_jank_cause};
use crate::local_bridge::clamp_video_packet_size;
use crate::policy::evaluate_default_policy;
use crate::signaling::{ConnectCommand, CoreController, SessionEvent, SessionState};

const CORE_ABI_VERSION: u32 = 1;
const INVALID_CODE: i32 = -5;
const INVALID_CAPTURE: i32 = -6;

pub struct KfrCoreControllerHandle {
    inner: Mutex<CoreController>,
}

#[derive(Serialize)]
struct SnapshotDto {
    state: String,
    transport_tier: Option<String>,
    session_id: Option<String>,
    target_device_id: Option<String>,
    capture_settings: Option<CaptureSettingRequest>,
}

/// # Safety
///
/// A non-null pointer must reference a readable, NUL-terminated byte string
/// in one allocation, with the terminator within `isize::MAX` bytes. The
/// bytes must remain alive and immutable for `'a`.
unsafe fn cstr_to_str<'a>(ptr: *const c_char) -> Option<&'a str> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: The caller supplies the allocation, termination and lifetime guarantees.
    unsafe { CStr::from_ptr(ptr) }.to_str().ok()
}

fn to_owned_c_string(s: String) -> *mut c_char {
    CString::new(s)
        .map(CString::into_raw)
        .unwrap_or_else(|_| null_mut())
}

fn decode_platform(code: u8) -> Option<DevicePlatform> {
    Some(match code {
        0 => DevicePlatform::Windows,
        1 => DevicePlatform::Macos,
        2 => DevicePlatform::Linux,
        3 => DevicePlatform::Ios,
        4 => DevicePlatform::Android,
        _ => return None,
    })
}

fn decode_tier(code: u8) -> Option<TransportTier> {
    Some(match code {
        1 => TransportTier::L1DirectUdp,
        2 => TransportTier::L2QuicRelay,
        3 => TransportTier::L3Tls443Fallback,
        _ => return None,
    })
}

fn decode_codec(code: u8) -> Option<VideoCodec> {
    Some(match code {
        1 => VideoCodec::H264,
        2 => VideoCodec::Hevc,
        3 => VideoCodec::Av1,
        _ => return None,
    })
}

fn decode_chroma(code: u8) -> Option<ChromaFormat> {
    Some(match code {
        1 => ChromaFormat::Yuv420,
        2 => ChromaFormat::Yuv444,
        _ => return None,
    })
}

fn tier_name(tier: TransportTier) -> &'static str {
    match tier {
        TransportTier::L1DirectUdp => "l1_direct_udp",
        TransportTier::L2QuicRelay => "l2_quic_relay",
        TransportTier::L3Tls443Fallback => "l3_tls443_fallback",
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn kfr_core_abi_version() -> u32 {
    CORE_ABI_VERSION
}

/// Re-exports the native `kfr_stream.h` interface table from `kfr_core.dll` / `libkfr_core.dylib`.
#[unsafe(no_mangle)]
pub extern "C" fn kfr_core_exchange_stream_interface(abi_version: u32) -> *const c_void {
    catch_unwind(|| unsafe { crate::ffi::exchange_raw_stream_interface(abi_version) })
        .unwrap_or(std::ptr::null())
}

#[unsafe(no_mangle)]
pub extern "C" fn kfr_core_controller_create() -> *mut KfrCoreControllerHandle {
    catch_unwind(|| {
        Box::into_raw(Box::new(KfrCoreControllerHandle {
            inner: Mutex::new(CoreController::new()),
        }))
    })
    .unwrap_or_else(|_| null_mut())
}

/// # Safety
///
/// A non-null handle must come from `kfr_core_controller_create` and have no
/// concurrent or subsequent users. Destroy it only once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_controller_destroy(handle: *mut KfrCoreControllerHandle) {
    if handle.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Handle was allocated by `kfr_core_controller_create` and is destroyed once.
        unsafe { drop(Box::from_raw(handle)) };
    }));
}

/// # Safety
///
/// A non-null handle must be live for the duration of the call. Each non-null
/// string must be readable, NUL-terminated and immutable until return.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_controller_connect(
    handle: *mut KfrCoreControllerHandle,
    target_device_id: *const c_char,
    session_id: *const c_char,
    user_id: *const c_char,
    client_device_id: *const c_char,
    platform_code: u8,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(ctrl) = (unsafe { handle.as_ref() }) else {
            return -1;
        };
        // SAFETY: The caller keeps the input strings live and immutable until return.
        let strings = unsafe {
            (
                cstr_to_str(target_device_id),
                cstr_to_str(session_id),
                cstr_to_str(user_id),
                cstr_to_str(client_device_id),
            )
        };
        let (Some(target), Some(sid), Some(uid), Some(cid)) = strings else {
            return -2;
        };
        let Some(client_platform) = decode_platform(platform_code) else {
            return INVALID_CODE;
        };

        let mut guard = match ctrl.inner.lock() {
            Ok(g) => g,
            Err(_) => return -3,
        };
        let cmd = ConnectCommand {
            target_device_id: target.to_owned(),
            options: ConnectOptions {
                protocol_version: PROTOCOL_VERSION,
                session_id: sid.to_owned(),
                client_user_id: uid.to_owned(),
                client_device_id: cid.to_owned(),
                client_platform,
                supported_codecs: vec![VideoCodec::Av1, VideoCodec::Hevc, VideoCodec::H264],
                feature_manifest: FeatureManifest::default(),
            },
        };
        match guard.connect(cmd) {
            Ok(()) => 0,
            Err(_) => -4,
        }
    }))
    .unwrap_or(-99)
}

/// Applies a transport/signaling lifecycle event to the Rust `Session` state machine.
/// `event_code`: 1=Dialed, 2=Authorized, 3=RouteReady, 4=RouteFailed, 5=TransportClosed.
/// `tier_code`: 1=L1DirectUdp, 2=L2QuicRelay, 3=L3Tls443Fallback.
/// Events without a route also accept 0 for an unspecified tier.
///
/// # Safety
///
/// A non-null handle must be live. A non-null session ID must be readable,
/// NUL-terminated and immutable until return.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_controller_apply_event(
    handle: *mut KfrCoreControllerHandle,
    session_id: *const c_char,
    event_code: u8,
    tier_code: u8,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(ctrl) = (unsafe { handle.as_ref() }) else {
            return -1;
        };
        // SAFETY: The caller keeps the session ID live and immutable until return.
        let Some(sid) = (unsafe { cstr_to_str(session_id) }) else {
            return -2;
        };
        let tier = decode_tier(tier_code);
        if tier.is_none() && tier_code != 0 {
            return INVALID_CODE;
        }
        let event = match (event_code, tier) {
            (1, _) => SessionEvent::Dialed,
            (2, _) => SessionEvent::Authorized,
            (3, Some(tier)) => SessionEvent::RouteReady(tier),
            (4, Some(tier)) => SessionEvent::RouteFailed(tier),
            (5, _) => SessionEvent::TransportClosed,
            _ => return INVALID_CODE,
        };
        let mut guard = match ctrl.inner.lock() {
            Ok(g) => g,
            Err(_) => return -3,
        };
        match guard.apply_session_event(sid, event) {
            Ok(()) => 0,
            Err(_) => -4,
        }
    }))
    .unwrap_or(-99)
}

/// Updates capture settings for the current stream.
///
/// # Safety
///
/// A non-null handle must be live for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_controller_update_capture(
    handle: *mut KfrCoreControllerHandle,
    codec_code: u8,
    width: u32,
    height: u32,
    fps: u16,
    bitrate_kbps: u32,
    chroma_code: u8,
    hdr10: u8,
) -> i32 {
    let request = capture_request(
        codec_code,
        width,
        height,
        fps,
        bitrate_kbps,
        chroma_code,
        hdr10,
    );
    // SAFETY: The caller keeps the controller handle live until return.
    unsafe { update_capture(handle, None, request) }
}

/// Updates capture settings only if the provided session ID owns the stream.
///
/// # Safety
///
/// A non-null handle must be live. A non-null session ID must be readable,
/// NUL-terminated and immutable until return.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_controller_update_capture_for_session(
    handle: *mut KfrCoreControllerHandle,
    session_id: *const c_char,
    codec_code: u8,
    width: u32,
    height: u32,
    fps: u16,
    bitrate_kbps: u32,
    chroma_code: u8,
    hdr10: u8,
) -> i32 {
    // SAFETY: The caller keeps the session ID live and immutable until return.
    let Some(session_id) = (unsafe { cstr_to_str(session_id) }) else {
        return -2;
    };
    let request = capture_request(
        codec_code,
        width,
        height,
        fps,
        bitrate_kbps,
        chroma_code,
        hdr10,
    );
    // SAFETY: The caller keeps the controller handle live until return.
    unsafe { update_capture(handle, Some(session_id), request) }
}

fn capture_request(
    codec_code: u8,
    width: u32,
    height: u32,
    fps: u16,
    bitrate_kbps: u32,
    chroma_code: u8,
    hdr10: u8,
) -> Result<CaptureSettingRequest, i32> {
    let (Some(codec), Some(chroma)) = (decode_codec(codec_code), decode_chroma(chroma_code)) else {
        return Err(INVALID_CODE);
    };
    if width == 0
        || height == 0
        || !(1..=240).contains(&fps)
        || !(1_000..=500_000).contains(&bitrate_kbps)
    {
        return Err(INVALID_CAPTURE);
    }
    Ok(CaptureSettingRequest {
        codec,
        width,
        height,
        fps,
        bitrate_kbps,
        chroma,
        hdr10: hdr10 != 0,
    })
}

/// # Safety
///
/// A non-null handle must be live for the duration of the call.
unsafe fn update_capture(
    handle: *mut KfrCoreControllerHandle,
    session_id: Option<&str>,
    request: Result<CaptureSettingRequest, i32>,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(ctrl) = (unsafe { handle.as_ref() }) else {
            return -1;
        };
        let request = match request {
            Ok(request) => request,
            Err(code) => return code,
        };
        let mut guard = match ctrl.inner.lock() {
            Ok(g) => g,
            Err(_) => return -3,
        };
        if session_id.is_some_and(|session_id| {
            !guard
                .connection()
                .is_some_and(|command| command.options.session_id == session_id)
        }) {
            return -4;
        }
        match guard.update_capture_settings(request) {
            Ok(()) => 0,
            Err(_) => -4,
        }
    }))
    .unwrap_or(-99)
}

/// Disconnects the current connection, if any.
///
/// # Safety
///
/// A non-null handle must be live for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_controller_disconnect(handle: *mut KfrCoreControllerHandle) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let Some(ctrl) = unsafe { handle.as_ref() }
            && let Ok(mut guard) = ctrl.inner.lock()
        {
            guard.disconnect();
        }
    }));
}

/// Disconnects the matching session, returning -4 for a stale or absent session.
///
/// # Safety
///
/// A non-null handle must be live. A non-null session ID must be readable,
/// NUL-terminated and immutable until return.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_controller_disconnect_for_session(
    handle: *mut KfrCoreControllerHandle,
    session_id: *const c_char,
) -> i32 {
    // TransportClosed already validates the session ID while holding the controller lock.
    // SAFETY: This function has the same handle and string requirements as apply_event.
    unsafe { kfr_core_controller_apply_event(handle, session_id, 5, 0) }
}

/// # Safety
///
/// A non-null handle must be live for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_controller_snapshot_json(
    handle: *mut KfrCoreControllerHandle,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(ctrl) = (unsafe { handle.as_ref() }) else {
            return null_mut();
        };
        let Ok(guard) = ctrl.inner.lock() else {
            return null_mut();
        };
        let snap = guard.session_snapshot();
        let (state_str, tier_str) = match snap.state {
            SessionState::Idle => ("Idle", None),
            SessionState::Dialing => ("Dialing", None),
            SessionState::Authorizing => ("Authorizing", None),
            SessionState::SelectingRoute(t) => ("SelectingRoute", Some(tier_name(t).to_owned())),
            SessionState::Streaming(t) => ("Streaming", Some(tier_name(t).to_owned())),
            SessionState::Disconnected => ("Disconnected", None),
        };
        let dto = SnapshotDto {
            state: state_str.to_owned(),
            transport_tier: tier_str,
            session_id: snap.session_id,
            target_device_id: snap.target_device_id,
            capture_settings: snap.capture_settings,
        };
        serde_json::to_string(&dto)
            .map(to_owned_c_string)
            .unwrap_or_else(|_| null_mut())
    }))
    .unwrap_or_else(|_| null_mut())
}

/// Returns 0 on error. The checked variant returns a signed error code.
#[unsafe(no_mangle)]
pub extern "C" fn kfr_core_clamp_video_packet_size(tier_code: u8, requested_size: u16) -> u16 {
    u16::try_from(kfr_core_clamp_video_packet_size_checked(
        tier_code,
        requested_size,
    ))
    .unwrap_or(0)
}

/// Returns the clamped size, or a negative error code.
#[unsafe(no_mangle)]
pub extern "C" fn kfr_core_clamp_video_packet_size_checked(
    tier_code: u8,
    requested_size: u16,
) -> i32 {
    catch_unwind(|| {
        decode_tier(tier_code).map_or(INVALID_CODE, |tier| {
            i32::from(clamp_video_packet_size(tier, requested_size))
        })
    })
    .unwrap_or(-99)
}

/// # Safety
///
/// Each non-null string must be readable, NUL-terminated and immutable until return.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_evaluate_gpu_policy_json(
    role: *const c_char,
    platform: *const c_char,
    gpu_name: *const c_char,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let read = |ptr: *const c_char, default| {
            if ptr.is_null() {
                return Some(default);
            }
            // SAFETY: The caller keeps the non-null input strings live and immutable.
            unsafe { cstr_to_str(ptr) }
        };
        let (Some(role_s), Some(plat_s), Some(gpu_s)) = (
            read(role, "client"),
            read(platform, "windows"),
            read(gpu_name, ""),
        ) else {
            return null_mut();
        };
        let verdict = evaluate_default_policy(role_s, plat_s, gpu_s);
        serde_json::to_string(&verdict)
            .map(to_owned_c_string)
            .unwrap_or_else(|_| null_mut())
    }))
    .unwrap_or_else(|_| null_mut())
}

/// Returns redacted UTF-8 text or JSON. Free the result with kfr_core_string_free.
///
/// # Safety
///
/// A non-null input must be readable, NUL-terminated and immutable until return.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_diagnostics_redact_json(
    input_utf8: *const c_char,
) -> *mut c_char {
    catch_unwind(|| {
        // SAFETY: The caller supplies the allocation, termination and lifetime guarantees.
        (unsafe { cstr_to_str(input_utf8) })
            .map(redact_secrets)
            .map_or_else(null_mut, to_owned_c_string)
    })
    .unwrap_or_else(|_| null_mut())
}

#[unsafe(no_mangle)]
pub extern "C" fn kfr_core_telemetry_classify_jank(
    capture_us: u64,
    encode_us: u64,
    network_us: u64,
    jitter_us: u64,
    decode_us: u64,
    render_us: u64,
    dropped_before: u32,
) -> u8 {
    let breakdown = FrameLatencyBreakdown {
        capture_us,
        encode_us,
        network_us,
        jitter_us,
        decode_us,
        render_us,
        ..Default::default()
    };
    match classify_jank_cause(&breakdown, dropped_before) {
        JankCause::Capture => 0,
        JankCause::Encode => 1,
        JankCause::Transport => 2,
        JankCause::Decode => 3,
        JankCause::Render => 4,
        JankCause::FrameLoss => 5,
    }
}

/// Sorts a JSON array of peer candidates. Free the result with kfr_core_string_free.
///
/// # Safety
///
/// A non-null input must be readable, NUL-terminated and immutable until return.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_rank_candidates_json(
    candidates_json: *const c_char,
) -> *mut c_char {
    catch_unwind(|| {
        // SAFETY: The caller supplies the allocation, termination and lifetime guarantees.
        let Some(input) = (unsafe { cstr_to_str(candidates_json) }) else {
            return null_mut();
        };
        let Ok(mut candidates) = serde_json::from_str::<Vec<PeerCandidate>>(input) else {
            return null_mut();
        };
        rank_candidates(&mut candidates);
        serde_json::to_string(&candidates).map_or_else(|_| null_mut(), to_owned_c_string)
    })
    .unwrap_or_else(|_| null_mut())
}

/// Returns 0 for a valid port, -1 for zero and -2 for Apollo admin HTTPS.
#[unsafe(no_mangle)]
pub extern "C" fn kfr_core_port_forward_validate(remote_port: u16) -> i32 {
    match validate_port(remote_port) {
        Ok(()) => 0,
        Err(PortForwardError::ForbiddenAdminPort) => -2,
        Err(_) => -1,
    }
}

/// # Safety
///
/// A non-null pointer must come from this module and be freed only once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_string_free(ptr: *mut c_char) {
    if ptr.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Pointer was returned by `CString::into_raw` from this module.
        unsafe { drop(CString::from_raw(ptr)) };
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_and_ranks_json_through_owned_c_strings() {
        // SAFETY: The inputs are live C strings. Each non-null returned string is freed once.
        unsafe {
            let redacted = kfr_core_diagnostics_redact_json(
                c"{\"password\":\"c-api-secret\",\"message\":\"Bearer c-api-token\",\"status\":\"ready\"}".as_ptr(),
            );
            assert!(!redacted.is_null());
            let json: serde_json::Value =
                serde_json::from_slice(CStr::from_ptr(redacted).to_bytes()).unwrap();
            kfr_core_string_free(redacted);
            assert_eq!(
                json,
                serde_json::json!({
                    "message": "Bearer [REDACTED]",
                    "password": "[REDACTED]",
                    "status": "ready",
                })
            );

            let ranked = kfr_core_rank_candidates_json(
                c"[{\"kind\":\"tls443_fallback\",\"address\":\"8.8.8.8:443\"},{\"kind\":\"host\",\"address\":\"[2606:4700::1]:22\"},{\"kind\":\"host\",\"address\":\"100.64.0.1:22\"},{\"kind\":\"host\",\"address\":\"10.0.0.1:22\"}]".as_ptr(),
            );
            assert!(!ranked.is_null());
            let candidates: Vec<PeerCandidate> =
                serde_json::from_slice(CStr::from_ptr(ranked).to_bytes()).unwrap();
            kfr_core_string_free(ranked);
            assert_eq!(
                candidates
                    .iter()
                    .map(|candidate| candidate.address)
                    .collect::<Vec<_>>(),
                [
                    "10.0.0.1:22",
                    "100.64.0.1:22",
                    "[2606:4700::1]:22",
                    "8.8.8.8:443"
                ]
                .map(|address| address.parse::<std::net::SocketAddr>().unwrap())
            );

            let empty = kfr_core_rank_candidates_json(c"[]".as_ptr());
            assert!(!empty.is_null());
            assert_eq!(CStr::from_ptr(empty), c"[]");
            kfr_core_string_free(empty);
        }
    }

    #[test]
    fn rejects_invalid_c_inputs_and_keeps_scalar_codes_stable() {
        let invalid_utf8 = c"\xff";
        // SAFETY: All non-null inputs are live, NUL-terminated strings.
        unsafe {
            assert!(kfr_core_diagnostics_redact_json(std::ptr::null()).is_null());
            assert!(kfr_core_diagnostics_redact_json(invalid_utf8.as_ptr()).is_null());
            assert!(kfr_core_rank_candidates_json(std::ptr::null()).is_null());
            assert!(kfr_core_rank_candidates_json(invalid_utf8.as_ptr()).is_null());
            assert!(kfr_core_rank_candidates_json(c"[".as_ptr()).is_null());
            assert!(
                kfr_core_rank_candidates_json(
                    c"[{\"kind\":\"host\",\"address\":\"no-bytes\"}]".as_ptr()
                )
                .is_null()
            );
        }
        assert_eq!(kfr_core_port_forward_validate(0), -1);
        assert_eq!(kfr_core_port_forward_validate(47990), -2);
        assert_eq!(kfr_core_port_forward_validate(443), 0);
        assert_eq!(kfr_core_port_forward_validate(u16::MAX), 0);

        assert_eq!(kfr_core_telemetry_classify_jank(100, 0, 0, 0, 0, 0, 0), 0);
        assert_eq!(kfr_core_telemetry_classify_jank(0, 100, 0, 0, 0, 0, 0), 1);
        assert_eq!(kfr_core_telemetry_classify_jank(0, 0, 60, 60, 100, 0, 0), 2);
        assert_eq!(
            kfr_core_telemetry_classify_jank(0, 0, u64::MAX, 10, 100, 0, 0),
            2
        );
        assert_eq!(kfr_core_telemetry_classify_jank(0, 0, 0, 0, 100, 0, 0), 3);
        assert_eq!(kfr_core_telemetry_classify_jank(0, 0, 0, 0, 0, 100, 0), 4);
        assert_eq!(kfr_core_telemetry_classify_jank(0, 0, 0, 0, 0, 100, 1), 5);
    }

    #[test]
    fn c_api_session_lifecycle_and_gpu_policy_round_trip() {
        assert_eq!(kfr_core_abi_version(), 1);
        assert!(!kfr_core_exchange_stream_interface(1).is_null());
        assert_eq!(kfr_core_clamp_video_packet_size(2, 1400), 1024);
        assert_eq!(kfr_core_clamp_video_packet_size(1, 1400), 1400);

        let handle = kfr_core_controller_create();
        assert!(!handle.is_null());

        unsafe {
            assert_eq!(
                kfr_core_controller_connect(
                    handle,
                    c"local-this-windows".as_ptr(),
                    c"sess-1".as_ptr(),
                    c"local-user".as_ptr(),
                    c"win-client".as_ptr(),
                    0
                ),
                0
            );
            assert_eq!(
                kfr_core_controller_apply_event(handle, c"sess-1".as_ptr(), 1, 1),
                0
            );
            assert_eq!(
                kfr_core_controller_apply_event(handle, c"sess-1".as_ptr(), 2, 1),
                0
            );
            assert_eq!(
                kfr_core_controller_apply_event(handle, c"sess-1".as_ptr(), 3, 1),
                0
            );
            assert_eq!(
                kfr_core_controller_update_capture(handle, 3, 2560, 1440, 120, 20_000, 1, 0),
                0
            );

            let snap_ptr = kfr_core_controller_snapshot_json(handle);
            assert!(!snap_ptr.is_null());
            let snap_json = CStr::from_ptr(snap_ptr).to_str().unwrap();
            assert!(snap_json.contains("\"state\":\"Streaming\""));
            assert!(snap_json.contains("\"codec\":\"av1\""));
            kfr_core_string_free(snap_ptr);

            let policy_ptr = kfr_core_evaluate_gpu_policy_json(
                c"client".as_ptr(),
                c"windows".as_ptr(),
                c"Intel(R) Arc(TM) B580 Graphics".as_ptr(),
            );
            assert!(!policy_ptr.is_null());
            let policy_json = CStr::from_ptr(policy_ptr).to_str().unwrap();
            assert!(policy_json.contains("win-intel-arc-qsv-full-av1-hevc444"));
            kfr_core_string_free(policy_ptr);

            kfr_core_controller_disconnect(handle);
            kfr_core_controller_destroy(handle);
        }
    }

    #[test]
    fn rejects_unknown_codes_and_capture_bounds_without_mutating_session() {
        let handle = kfr_core_controller_create();
        assert!(!handle.is_null());
        let session = c"session".as_ptr();
        // SAFETY: The handle is live and each string is backed by a C string literal.
        unsafe {
            let connect = |code| {
                kfr_core_controller_connect(
                    handle,
                    c"host".as_ptr(),
                    session,
                    c"user".as_ptr(),
                    c"client".as_ptr(),
                    code,
                )
            };
            assert_eq!(connect(5), INVALID_CODE);
            assert_eq!(connect(4), 0);
            assert_eq!(
                kfr_core_controller_apply_event(handle, session, 1, 255),
                INVALID_CODE
            );
            assert_eq!(kfr_core_controller_apply_event(handle, session, 1, 0), 0);
            assert_eq!(kfr_core_controller_apply_event(handle, session, 2, 3), 0);
            for (event, tier) in [(0, 1), (3, 0), (4, 4)] {
                assert_eq!(
                    kfr_core_controller_apply_event(handle, session, event, tier),
                    INVALID_CODE
                );
            }
            assert_eq!(kfr_core_controller_apply_event(handle, session, 3, 1), 0);

            let update = |codec, chroma, width, height, fps, bitrate| {
                kfr_core_controller_update_capture(
                    handle, codec, width, height, fps, bitrate, chroma, 0,
                )
            };
            assert_eq!(update(0, 1, 1, 1, 60, 1_000), INVALID_CODE);
            assert_eq!(update(4, 1, 1, 1, 60, 1_000), INVALID_CODE);
            assert_eq!(update(1, 0, 1, 1, 60, 1_000), INVALID_CODE);
            assert_eq!(update(1, 3, 1, 1, 60, 1_000), INVALID_CODE);
            for (width, height, fps, bitrate) in [
                (0, 1, 60, 1_000),
                (1, 0, 60, 1_000),
                (1, 1, 0, 1_000),
                (1, 1, 241, 1_000),
                (1, 1, 60, 999),
                (1, 1, 60, 500_001),
            ] {
                assert_eq!(update(1, 1, width, height, fps, bitrate), INVALID_CAPTURE);
            }
            let guard = (*handle).inner.lock().unwrap();
            assert_eq!(
                guard.session_snapshot().capture_settings,
                Some(CaptureSettingRequest::lan_default())
            );
            drop(guard);
            assert_eq!(update(2, 2, 1, 1, 1, 1_000), 0);
            assert_eq!(update(3, 1, 1, 1, 240, 500_000), 0);
            kfr_core_controller_destroy(handle);
        }
        assert_eq!(
            kfr_core_clamp_video_packet_size_checked(4, 1400),
            INVALID_CODE
        );
        assert_eq!(kfr_core_clamp_video_packet_size(4, 1400), 0);
        assert_eq!(
            kfr_core_clamp_video_packet_size_checked(3, u16::MAX),
            i32::from(u16::MAX)
        );
    }

    #[test]
    fn scoped_commands_reject_a_previous_session_after_reconnect() {
        let handle = kfr_core_controller_create();
        assert!(!handle.is_null());
        let old = c"old".as_ptr();
        let current = c"current".as_ptr();
        // SAFETY: The handle is live and each string is backed by a C string literal.
        unsafe {
            let connect = |session| {
                kfr_core_controller_connect(
                    handle,
                    c"host".as_ptr(),
                    session,
                    c"user".as_ptr(),
                    c"client".as_ptr(),
                    0,
                )
            };
            let update = |session| {
                kfr_core_controller_update_capture_for_session(
                    handle, session, 2, 1920, 1080, 240, 20_000, 1, 1,
                )
            };
            assert_eq!(kfr_core_controller_disconnect_for_session(handle, old), -4);
            assert_eq!(connect(old), 0);
            assert_eq!(kfr_core_controller_disconnect_for_session(handle, old), 0);
            assert_eq!(connect(current), 0);
            assert_eq!(update(current), -4);
            for event in [1, 2, 3] {
                assert_eq!(
                    kfr_core_controller_apply_event(handle, current, event, 1),
                    0
                );
            }
            assert_eq!(update(old), -4);
            assert_eq!(kfr_core_controller_disconnect_for_session(handle, old), -4);
            assert_eq!(update(current), 0);
            assert_eq!(
                kfr_core_controller_disconnect_for_session(handle, current),
                0
            );
            assert_eq!(update(current), -4);
            assert_eq!(
                kfr_core_controller_disconnect_for_session(handle, current),
                -4
            );
            kfr_core_controller_destroy(handle);
        }
    }
}
