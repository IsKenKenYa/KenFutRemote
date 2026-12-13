use std::{
    collections::VecDeque,
    fs::{File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::{Mutex, Once, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};

use hbb_common::log::{self, Level, LevelFilter, Log, Metadata, Record};
use serde::Serialize;
use serde_json::{Value, json};

const MAX_RING_ENTRIES: usize = 256;
const MAX_LOG_FILE_BYTES: u64 = 2 * 1024 * 1024;
const REPORT_TAIL_ENTRIES: usize = 60;

#[derive(Clone, Serialize)]
pub(crate) struct LogEntry {
    pub(crate) ts_ms: u64,
    pub(crate) level: &'static str,
    pub(crate) target: String,
    pub(crate) message: String,
}

#[derive(Clone, Serialize)]
pub(crate) struct ConnectionErrorDiagnostic {
    pub(crate) error_code: &'static str,
    pub(crate) error_message: String,
    pub(crate) error_detail: String,
    pub(crate) verbose_mode: bool,
    pub(crate) diagnostic_report: String,
}

struct LogStore {
    entries: VecDeque<LogEntry>,
    file_path: Option<PathBuf>,
    file: Option<File>,
    written_bytes: u64,
}

impl LogStore {
    fn new() -> Self {
        Self {
            entries: VecDeque::with_capacity(MAX_RING_ENTRIES),
            file_path: None,
            file: None,
            written_bytes: 0,
        }
    }

    fn attach_file(&mut self, dir: &Path) {
        let path = dir.join("kfr-bridge.log");
        let mut initial_len = 0u64;
        if let Ok(meta) = std::fs::metadata(&path) {
            if meta.len() > MAX_LOG_FILE_BYTES {
                let _ = std::fs::write(&path, b"");
            } else {
                initial_len = meta.len();
            }
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .ok();
        self.file_path = Some(path);
        self.file = file;
        self.written_bytes = initial_len;
    }

    fn push(&mut self, entry: LogEntry) {
        let line = format!(
            "{} [{}] {}: {}\n",
            entry.ts_ms, entry.level, entry.target, entry.message
        );
        if self.written_bytes.saturating_add(line.len() as u64) > MAX_LOG_FILE_BYTES {
            if let Some(path) = self.file_path.as_ref() {
                let _ = std::fs::write(path, b"");
                self.file = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                    .ok();
                self.written_bytes = 0;
            }
        }
        if let Some(file) = self.file.as_mut() {
            if file.write_all(line.as_bytes()).is_ok() {
                self.written_bytes = self.written_bytes.saturating_add(line.len() as u64);
            }
        }
        if self.entries.len() >= MAX_RING_ENTRIES {
            self.entries.pop_front();
        }
        self.entries.push_back(entry);
    }
}

struct BridgeLogger;

static STORE: OnceLock<Mutex<LogStore>> = OnceLock::new();
static LOGGER_INIT: Once = Once::new();
static LOGGER: BridgeLogger = BridgeLogger;

fn store() -> &'static Mutex<LogStore> {
    STORE.get_or_init(|| Mutex::new(LogStore::new()))
}

pub(crate) fn is_verbose_build() -> bool {
    if cfg!(debug_assertions) {
        return true;
    }
    if matches!(option_env!("KFR_BUILD_CHANNEL"), Some("dev" | "debug")) {
        return true;
    }
    matches!(
        std::env::var("KFR_DEV_DIAGNOSTICS").as_deref(),
        Ok("1" | "true" | "TRUE")
    )
}

pub(crate) fn init(config_dir: &Path) {
    if let Ok(mut guard) = store().lock() {
        guard.attach_file(config_dir);
    }
    LOGGER_INIT.call_once(|| {
        let level = if is_verbose_build() {
            LevelFilter::Debug
        } else {
            LevelFilter::Info
        };
        if log::set_logger(&LOGGER).is_ok() {
            log::set_max_level(level);
        }
    });
}

impl Log for BridgeLogger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        let target = metadata.target();
        if metadata.level() <= Level::Warn {
            return true;
        }
        let is_core_target = target.starts_with("kfr_rd_bridge")
            || target.starts_with("librustdesk")
            || target.starts_with("rustdesk")
            || target.starts_with("hbb_common")
            || target.starts_with("scrap")
            || target.starts_with("base");
        if !is_core_target {
            return false;
        }
        if is_verbose_build() {
            metadata.level() <= Level::Debug
        } else {
            metadata.level() <= Level::Info
        }
    }

    fn log(&self, record: &Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let message = sanitize_log_line(&record.args().to_string());
        let entry = LogEntry {
            ts_ms: now_ms(),
            level: level_str(record.level()),
            target: record.target().to_owned(),
            message,
        };
        if let Ok(mut guard) = store().lock() {
            guard.push(entry);
        }
    }

    fn flush(&self) {
        if let Ok(mut guard) = store().lock() {
            if let Some(file) = guard.file.as_mut() {
                let _ = file.flush();
            }
        }
    }
}

pub(crate) fn record_event(level: Level, target: &str, message: impl AsRef<str>) {
    let min = if is_verbose_build() {
        Level::Debug
    } else {
        Level::Info
    };
    if level > min {
        return;
    }
    let entry = LogEntry {
        ts_ms: now_ms(),
        level: level_str(level),
        target: target.to_owned(),
        message: sanitize_log_line(message.as_ref()),
    };
    if let Ok(mut guard) = store().lock() {
        guard.push(entry);
    }
}

pub(crate) fn classify_connection_error(
    peer_id: &str,
    raw_title: &str,
    raw_text: &str,
) -> ConnectionErrorDiagnostic {
    let title = sanitize_log_line(raw_title.trim());
    let text = sanitize_log_line(raw_text.trim());
    let combined_lower = format!("{title} {text}").to_ascii_lowercase();

    let (error_code, user_message) = if title == "Apollo/Moonlight" && !text.is_empty() {
        ("KFR-CONN-1006", text.as_str())
    } else if contains_any(
        &combined_lower,
        &[
            "offline",
            "does not exist",
            "not exist",
            "not online",
            "id_not_found",
            "peer_not_found",
        ],
    ) {
        (
            "KFR-CONN-1001",
            "对方设备当前离线或设备 ID 不存在，请确认对方已启动并在线。",
        )
    } else if contains_any(
        &combined_lower,
        &[
            "password",
            "verification",
            "rejected",
            "denied",
            "not allowed",
            "unauthorized",
            "wrong",
            "2fa",
        ],
    ) {
        (
            "KFR-CONN-1002",
            "身份验证未通过或连接被对方拒绝，请检查访问密码或同账号免密设置。",
        )
    } else if contains_any(
        &combined_lower,
        &["timeout", "timed out", "deadline", "elapsed"],
    ) {
        (
            "KFR-CONN-1003",
            "连接超时，请检查双方网络、防火墙或中继服务器连通性。",
        )
    } else if contains_any(
        &combined_lower,
        &[
            "relay",
            "rendezvous",
            "key mismatch",
            "public key",
            "signature",
            "handshake",
            "server",
        ],
    ) {
        (
            "KFR-CONN-1004",
            "服务器握手或中继转发失败，请检查 ID/中继服务器地址与公钥 Key 配置。",
        )
    } else if contains_any(
        &combined_lower,
        &[
            "refused",
            "unreachable",
            "reset",
            "broken pipe",
            "unexpected eof",
            "closed",
            "disconnect",
        ],
    ) {
        (
            "KFR-CONN-1005",
            "网络连接中断或被对端重置，请检查对方设备状态与端口放行。",
        )
    } else {
        ("KFR-CONN-1000", "远端会话已断开，请检查对方设备状态后重试。")
    };

    let error_message = user_message.to_owned();
    let error_detail = match (title.is_empty(), text.is_empty()) {
        (true, true) => "引擎未返回额外错误文本（连接通道已关闭）。".to_owned(),
        (false, true) => title,
        (true, false) => text,
        (false, false) if title == text => title,
        (false, false) => format!("{title}: {text}"),
    };

    let verbose_mode = is_verbose_build();
    let diagnostic_report = build_report(peer_id, error_code, &error_message, &error_detail);

    ConnectionErrorDiagnostic {
        error_code,
        error_message,
        error_detail,
        verbose_mode,
        diagnostic_report,
    }
}

pub(crate) fn snapshot_json() -> Value {
    let verbose_mode = is_verbose_build();
    let (log_file, entries) = match store().lock() {
        Ok(guard) => (
            guard
                .file_path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            guard.entries.iter().cloned().collect::<Vec<_>>(),
        ),
        Err(_) => (String::new(), Vec::new()),
    };
    let report = format_entries_report(&entries);
    json!({
        "verbose_mode": verbose_mode,
        "log_file": log_file,
        "entries": entries,
        "report": report,
    })
}

pub(crate) fn sanitize_log_line(input: &str) -> String {
    let mut out = input.replace(['\r', '\n'], " ");
    for marker in [
        "password=",
        "password:",
        "\"password\":",
        "access_token=",
        "access_token:",
        "\"access_token\":",
        "token=",
        "\"token\":",
        "secret=",
        "Bearer ",
    ] {
        out = redact_after_marker(&out, marker);
    }
    out
}

fn redact_after_marker(input: &str, marker: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let marker_lower = marker.to_ascii_lowercase();
    let mut result = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while let Some(pos) = lower[cursor..].find(&marker_lower) {
        let start = cursor + pos;
        let value_start = start + marker.len();
        result.push_str(&input[cursor..value_start]);
        let rest = &input[value_start..];
        let trimmed_spaces = rest.len() - rest.trim_start().len();
        let after_ws = &rest[trimmed_spaces..];
        let quoted = after_ws.starts_with('"');
        let value_body = if quoted { &after_ws[1..] } else { after_ws };
        let end_rel = if quoted {
            value_body
                .find('"')
                .map(|i| trimmed_spaces + 1 + i + 1)
                .unwrap_or(rest.len())
        } else {
            value_body
                .find(|c: char| c.is_whitespace() || c == ',' || c == ';' || c == '&' || c == '}')
                .map(|i| trimmed_spaces + i)
                .unwrap_or(rest.len())
        };
        if quoted {
            result.push_str("\"[REDACTED]\"");
        } else {
            result.push_str("[REDACTED]");
        }
        cursor = value_start + end_rel;
    }
    result.push_str(&input[cursor..]);
    result
}

fn build_report(peer_id: &str, code: &str, user_message: &str, detail: &str) -> String {
    let bridge_ready = crate::config::STATE
        .try_lock()
        .map(|s| s.is_some())
        .unwrap_or(false);
    let (server_line, online) = if bridge_ready {
        let cfg = crate::config::ServerConfig::get();
        (
            format!(
                "Server: id={} | relay={} | api={} | has_key={}\n",
                cfg.id_server,
                cfg.relay_server,
                cfg.api_server,
                !cfg.key.trim().is_empty()
            ),
            crate::config::online_state(),
        )
    } else {
        ("Server: (uninitialized)\n".to_owned(), "uninitialized")
    };
    let build_kind = if is_verbose_build() {
        "dev/debug"
    } else {
        "release"
    };
    let entries = match store().lock() {
        Ok(guard) => {
            let skip = guard.entries.len().saturating_sub(REPORT_TAIL_ENTRIES);
            guard.entries.iter().skip(skip).cloned().collect::<Vec<_>>()
        }
        Err(_) => Vec::new(),
    };
    let mut report = String::new();
    report.push_str(&format!("KenFutRemote Diagnostic Report ({build_kind})\n"));
    report.push_str(&format!("Error Code: {code}\n"));
    report.push_str(&format!("Summary: {user_message}\n"));
    report.push_str(&format!("Raw Detail: {detail}\n"));
    report.push_str(&format!(
        "Peer: {peer_id} | OS: {} | Online State: {online}\n",
        std::env::consts::OS
    ));
    report.push_str(&server_line);
    report.push_str("--- Recent Logs ---\n");
    report.push_str(&format_entries_report(&entries));
    report
}

fn format_entries_report(entries: &[LogEntry]) -> String {
    if entries.is_empty() {
        return "(no logs captured)\n".to_owned();
    }
    let mut buf = String::new();
    for entry in entries {
        buf.push_str(&format!(
            "{} [{}] {}: {}\n",
            entry.ts_ms, entry.level, entry.target, entry.message
        ));
    }
    buf
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| haystack.contains(needle))
}

fn level_str(level: Level) -> &'static str {
    match level {
        Level::Error => "ERROR",
        Level::Warn => "WARN",
        Level::Info => "INFO",
        Level::Debug => "DEBUG",
        Level::Trace => "TRACE",
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
