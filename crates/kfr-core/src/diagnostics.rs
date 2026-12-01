//! Local, opt-in diagnostics for hardware compatibility and stream performance.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use kfr_protocol::signal::TransportTier;
use kfr_protocol::stream::VideoCodec;
use regex_automata::meta::Regex;
use serde::Serialize;
use serde_json::{Value, json};

use crate::extensions::telemetry::{FrameLatencyBreakdown, JankCause, LatencyPercentiles};
use crate::policy::PolicyVerdict;

const REDACTED: &str = "[REDACTED]";
const MAX_ENTRY_BYTES: usize = 64 * 1024;
const SECRET_LABEL: &str = r"(?:[a-z0-9]+[_-])*(?:
    pass[\x20_-]?(?:word|code|phrase)(?:[\x20_-]?hash)?|passwd|pwd|pin
    | (?:[th]?otp|mfa|2fa)(?:[\x20_-]?(?:code|secret))?
    | one[\x20_-]?time[\x20_-]?(?:password|passcode|code)
    | (?:pairing|streaming|login)[\x20_-]?(?:otp|code|pin|passcode)
    | (?:(?:ssh|wireguard)[\x20_-]?)?private[\x20_-]?key
    | (?:(?:access|refresh|session|auth|bearer|api)[\x20_-]?)?token
    | (?:relay[\x20_-]?)?ticket[\x20_-]?id
    | (?:proxy[\x20_-]?)?authorization|api[\x20_-]?key|argon2id[\x20_-]?hash
)";

static SECRET_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"(?ix)\A{SECRET_LABEL}\z")).expect("valid credential field pattern")
});
static PEM_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?is)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?(?:-----END [A-Z0-9 ]*PRIVATE KEY-----|\z)",
    )
    .expect("valid PEM key pattern")
});
static TEXT_SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r#"(?ix)
        (?:
          (?P<label>
            --{SECRET_LABEL}(?:[\t\x20]*=[\t\x20]*|[\t\x20]+)
            | \b{SECRET_LABEL}["']?[\t\x20]*[:=]\s*
            | \bbearer[\t\x20]+
          )
          (?:
            (?P<quote>
                "(?:\\(?s:.)|[^"\\])*"?
              | '(?:\\(?s:.)|[^'\\])*'?
            )
            | (?:(?:bearer|basic)[\t\x20]+)?[^\s"'][^\s]*
          )
          | \$argon2id\$[a-z0-9_+/.,=$-]*
        )"#
    ))
    .expect("valid text credential pattern")
});

/// Redacts structured JSON credential fields and recognizable credentials in text.
/// Valid JSON input produces valid JSON output.
pub fn redact_secrets(input: &str) -> String {
    if let Ok(mut value) = serde_json::from_str::<Value>(input) {
        redact_value(&mut value);
        return value.to_string();
    }
    redact_text(input)
}

fn redact_text(input: &str) -> String {
    let mut text = String::new();
    let mut end = 0;
    for key in PEM_KEY.find_iter(input) {
        text.push_str(&input[end..key.start()]);
        text.push_str(REDACTED);
        end = key.end();
    }
    text.push_str(&input[end..]);

    let mut result = String::new();
    let mut end = 0;
    for captures in TEXT_SECRET.captures_iter(&text) {
        let whole = captures.get_match().expect("iterated capture has a match");
        result.push_str(&text[end..whole.start()]);
        if let Some(label) = captures.get_group_by_name("label") {
            result.push_str(&text[label.range()]);
        }
        let quote = captures
            .get_group_by_name("quote")
            .map_or("", |span| &text[span.start..span.start + 1]);
        result.push_str(quote);
        result.push_str(REDACTED);
        result.push_str(quote);
        end = whole.end();
    }
    result.push_str(&text[end..]);
    result
}

fn redact_value(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            for (key, mut field) in std::mem::take(fields) {
                if SECRET_KEY.is_match(key.trim()) {
                    field = Value::String(REDACTED.into());
                } else {
                    redact_value(&mut field);
                }
                fields.insert(redact_text(&key), field);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(redact_value),
        Value::String(text) => {
            *text = if text.trim_start().starts_with(['{', '[']) {
                redact_secrets(text)
            } else {
                redact_text(text)
            };
        }
        _ => {}
    }
}

#[derive(Debug, Clone, Copy)]
pub struct DiagnosticConfig {
    pub enabled: bool,
    pub record_perf_samples: bool,
    pub max_log_entries: usize,
    pub max_file_bytes: usize,
    pub max_rotated_files: usize,
}

impl Default for DiagnosticConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            record_perf_samples: false,
            max_log_entries: 256,
            max_file_bytes: 1024 * 1024,
            max_rotated_files: 3,
        }
    }
}

#[derive(Debug, Default, Serialize)]
pub struct HardwareDiagnosticSnapshot {
    pub os: String,
    pub arch: String,
    pub cpu_cores: usize,
    pub gpu_name: String,
    pub policy_verdict: Option<PolicyVerdict>,
    pub video_codecs_supported: Vec<VideoCodec>,
    pub display_refresh_hz: Option<f64>,
    pub active_transport_tier: Option<TransportTier>,
    pub latency_percentiles: Option<LatencyPercentiles>,
    pub jank_counts: HashMap<JankCause, u64>,
}

pub struct DiagnosticRecorder {
    config: DiagnosticConfig,
    log_path: Option<PathBuf>,
    entries: VecDeque<Value>,
}

impl DiagnosticRecorder {
    /// Optionally appends to a caller-owned JSONL path. Use one recorder per path.
    /// A zero limit disables its sink. Entries larger than 64 KiB are discarded.
    pub fn new(config: DiagnosticConfig, log_path: Option<PathBuf>) -> Self {
        Self {
            config,
            log_path,
            entries: VecDeque::new(),
        }
    }

    /// Fields are built lazily so disabled recorders never collect or redact them.
    pub fn record(&mut self, event: &str, fields: impl FnOnce() -> Value) -> io::Result<()> {
        if !self.config.enabled {
            return Ok(());
        }
        let file = self
            .log_path
            .as_deref()
            .filter(|_| self.config.max_file_bytes > 0);
        if self.config.max_log_entries == 0 && file.is_none() {
            return Ok(());
        }

        let mut fields = fields();
        redact_value(&mut fields);
        let entry = json!({
            "timestamp_unix_ms": SystemTime::now().duration_since(UNIX_EPOCH)
                .unwrap_or_default().as_millis() as u64,
            "event": redact_secrets(event),
            "fields": fields,
        });
        let mut line = serde_json::to_vec(&entry).map_err(io::Error::other)?;
        line.push(b'\n');
        if line.len() > MAX_ENTRY_BYTES {
            return Ok(());
        }
        if self.config.max_log_entries > 0 {
            if self.entries.len() == self.config.max_log_entries {
                self.entries.pop_front();
            }
            self.entries.push_back(entry);
        }
        if let Some(path) = file.filter(|_| line.len() <= self.config.max_file_bytes) {
            append_jsonl(path, &line, &self.config)?;
        }
        Ok(())
    }

    pub fn record_perf_sample(
        &mut self,
        sample: impl FnOnce() -> FrameLatencyBreakdown,
    ) -> io::Result<()> {
        if !self.config.enabled || !self.config.record_perf_samples {
            return Ok(());
        }
        self.record("frame_latency", || json!(sample()))
    }

    /// Exports a redacted snapshot and the current ring without reading log files.
    pub fn export_bundle_json(
        &self,
        snapshot: &HardwareDiagnosticSnapshot,
    ) -> serde_json::Result<Option<String>> {
        if !self.config.enabled {
            return Ok(None);
        }
        #[derive(Serialize)]
        struct Bundle<'a> {
            snapshot: Value,
            logs: &'a VecDeque<Value>,
        }
        let mut snapshot = serde_json::to_value(snapshot)?;
        redact_value(&mut snapshot);
        serde_json::to_string(&Bundle {
            snapshot,
            logs: &self.entries,
        })
        .map(Some)
    }
}

fn append_jsonl(path: &Path, line: &[u8], config: &DiagnosticConfig) -> io::Result<()> {
    let open = || OpenOptions::new().create(true).append(true).open(path);
    let mut file = open()?;
    let file_bytes = file.metadata()?.len();
    if file_bytes.saturating_add(line.len() as u64) > config.max_file_bytes as u64 {
        drop(file);
        return rotate_jsonl(path, line, config.max_rotated_files);
    }
    if let Err(error) = file.write_all(line) {
        // Preserve the last complete line if a write failed after making progress.
        let _ = file.set_len(file_bytes);
        return Err(error);
    }
    Ok(())
}

fn rotate_jsonl(path: &Path, line: &[u8], max_rotated_files: usize) -> io::Result<()> {
    static NEXT_ROTATION: AtomicUsize = AtomicUsize::new(0);
    let staging = loop {
        let id = NEXT_ROTATION.fetch_add(1, Ordering::Relaxed);
        let candidate = with_suffix(path, &format!(".rotate-{}-{id}", std::process::id()));
        match fs::create_dir(&candidate) {
            Ok(()) => break candidate,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    };
    let result = (|| {
        let next = staging.join("next");
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&next)?;
        file.set_permissions(fs::metadata(path)?.permissions())?;
        file.write_all(line)?;
        drop(file);

        if max_rotated_files > 0 {
            let archive = staging.join("archive");
            // Snapshot the active file without removing its directory entry.
            if fs::hard_link(path, &archive).is_err() {
                fs::copy(path, &archive)?;
            }
            for index in (1..max_rotated_files).rev() {
                match fs::rename(rotated_path(path, index), rotated_path(path, index + 1)) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
            fs::rename(archive, rotated_path(path, 1))?;
        }
        // Readers see either the old active file or the complete replacement.
        fs::rename(next, path)
    })();
    let _ = fs::remove_dir_all(staging);
    result
}

fn rotated_path(path: &Path, index: usize) -> PathBuf {
    with_suffix(path, &format!(".{index}"))
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(path.as_os_str());
    name.push(suffix);
    name.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static NEXT_ID: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "kfr-diagnostics-{}-{}",
                std::process::id(),
                NEXT_ID.fetch_add(1, Ordering::Relaxed),
            ));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }

        fn log_path(&self) -> PathBuf {
            self.0.join("kfr.jsonl")
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn config() -> DiagnosticConfig {
        DiagnosticConfig {
            enabled: true,
            ..DiagnosticConfig::default()
        }
    }

    fn bundle(recorder: &DiagnosticRecorder, snapshot: &HardwareDiagnosticSnapshot) -> Value {
        serde_json::from_str(&recorder.export_bundle_json(snapshot).unwrap().unwrap()).unwrap()
    }

    #[test]
    fn redacts_credentials_in_free_text_and_multiline_private_keys() {
        let input = concat!(
            "connected; Authorization: Bearer eyJ.synthetic.sig\n",
            "raw bEaReR auth-token\n",
            "pass code = 948127\n",
            "password='my multi-word passphrase'; otp=463821\n",
            "--password \"escaped \\\"quote\\\" credentials\" connected\n",
            "PrivateKey = wireguard-key-material==\n",
            "private_key: -----BEGIN OPENSSH PRIVATE KEY-----\r\n",
            "ssh-private-material\r\n-----END OPENSSH PRIVATE KEY-----\n",
            "stored $argon2id$v=19$m=65536,t=3,p=1$NaCl$hash-bytes\n",
            "KFR_ADMIN_TOKEN=dotenv-credential --admin-token cli-credential\n",
            "Password==prefix-secret\n",
            "-----BEGIN PRIVATE KEY-----\nunterminated-private-material",
        );
        let redacted = redact_secrets(input);
        for secret in [
            "eyJ.synthetic.sig",
            "auth-token",
            "948127",
            "my multi-word passphrase",
            "463821",
            "credentials",
            "wireguard-key-material",
            "ssh-private-material",
            "PRIVATE KEY-----",
            "$argon2id$",
            "hash-bytes",
            "dotenv-credential",
            "cli-credential",
            "prefix-secret",
            "unterminated-private-material",
        ] {
            assert!(!redacted.contains(secret), "{secret} leaked in {redacted}");
        }
        assert!(redacted.starts_with("connected; Authorization: [REDACTED]"));
        assert!(redacted.contains(" connected\n"));
        assert_eq!(redact_secrets(&redacted), redacted);
    }

    #[test]
    fn redacts_json_values_of_any_type_and_recognizes_secrets_in_keys_and_messages() {
        let original = json!({
            "authorization": "key-without-a-scheme",
            "passCode": 948127,
            "TOTPSecret": ["otp-seed"],
            "private_key": {"contents": "private-bytes"},
            "KFR_ADMIN_TOKEN": "admin-token",
            "message": "Bearer oauth-token-for-logs",
            "Bearer credential-in-key": "ordinary value",
            "nested": [{"password": "quoted \"password\" value", "note": "safe"}],
            "json_message": r#"{"passcode":"embedded code","state":"ready"}"#,
        });
        let redacted = redact_secrets(&original.to_string());
        let value: Value = serde_json::from_str(&redacted).unwrap();
        for field in [
            "authorization",
            "passCode",
            "TOTPSecret",
            "private_key",
            "KFR_ADMIN_TOKEN",
        ] {
            assert_eq!(value[field], REDACTED);
        }
        assert_eq!(value["message"], "Bearer [REDACTED]");
        assert_eq!(value["Bearer [REDACTED]"], "ordinary value");
        assert_eq!(
            value["nested"][0],
            json!({"password": REDACTED, "note": "safe"})
        );
        assert_eq!(
            serde_json::from_str::<Value>(value["json_message"].as_str().unwrap()).unwrap(),
            json!({"passcode": REDACTED, "state": "ready"})
        );
        assert_eq!(
            redact_secrets(r#"{"pa\u0073sword":"escaped field"}"#),
            r#"{"password":"[REDACTED]"}"#
        );
    }

    #[test]
    fn disabled_recording_and_export_do_not_evaluate_fields_or_access_the_log_path() {
        let dir = TempDir::new();
        let path = dir.log_path();
        let config = DiagnosticConfig {
            record_perf_samples: true,
            ..DiagnosticConfig::default()
        };
        let mut recorder = DiagnosticRecorder::new(config, Some(path.clone()));
        recorder
            .record("event", || panic!("disabled log collected fields"))
            .unwrap();
        recorder
            .record_perf_sample(|| panic!("disabled log sampled a frame"))
            .unwrap();
        assert!(recorder.entries.is_empty());
        assert!(!path.exists());
        assert_eq!(
            recorder
                .export_bundle_json(&HardwareDiagnosticSnapshot::default())
                .unwrap(),
            None
        );

        let mut recorder = DiagnosticRecorder::new(
            DiagnosticConfig {
                max_log_entries: 0,
                max_file_bytes: 0,
                ..self::config()
            },
            Some(path.clone()),
        );
        recorder.record("event", || panic!("no log sinks")).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn keeps_recent_redacted_entries_and_exports_a_redacted_hardware_snapshot() {
        let mut recorder = DiagnosticRecorder::new(
            DiagnosticConfig {
                max_log_entries: 2,
                ..config()
            },
            None,
        );
        recorder
            .record_perf_sample(|| panic!("performance samples disabled"))
            .unwrap();
        recorder.record("evicted", || json!({})).unwrap();
        recorder
            .record("connected", || json!({"otp": 462910, "route": "direct"}))
            .unwrap();
        recorder
            .record(
                "passcode: 112233",
                || json!({"private_key": "key-material"}),
            )
            .unwrap();
        recorder
            .record("oversized", || json!({"data": "x".repeat(MAX_ENTRY_BYTES)}))
            .unwrap();
        assert_eq!(recorder.entries.len(), 2);
        assert_eq!(recorder.entries[0]["fields"]["otp"], REDACTED);
        assert_eq!(recorder.entries[1]["event"], "passcode: [REDACTED]");

        let mut verdict = crate::policy::evaluate_default_policy("client", "windows", "Unseen GPU");
        verdict.note = "config password=policy-secret".into();
        let snapshot = HardwareDiagnosticSnapshot {
            os: "windows".into(),
            arch: "x86_64".into(),
            cpu_cores: 8,
            gpu_name: "Unseen GPU (Bearer debug-credential)".into(),
            policy_verdict: Some(verdict),
            video_codecs_supported: vec![VideoCodec::H264],
            display_refresh_hz: Some(59.94),
            active_transport_tier: Some(TransportTier::L1DirectUdp),
            latency_percentiles: Some(LatencyPercentiles {
                sample_count: 1,
                p50: FrameLatencyBreakdown::default(),
                p90: FrameLatencyBreakdown::default(),
                p95: FrameLatencyBreakdown::default(),
                p99: FrameLatencyBreakdown::default(),
            }),
            jank_counts: HashMap::from([(JankCause::Render, 3)]),
        };
        let report = bundle(&recorder, &snapshot);
        assert_eq!(
            report["snapshot"]["gpu_name"],
            "Unseen GPU (Bearer [REDACTED]"
        );
        assert_eq!(
            report["snapshot"]["policy_verdict"]["note"],
            "config password=[REDACTED]"
        );
        assert_eq!(
            report["snapshot"]["video_codecs_supported"],
            json!(["h264"])
        );
        assert_eq!(report["snapshot"]["active_transport_tier"], "l1_direct_udp");
        assert_eq!(report["snapshot"]["latency_percentiles"]["sample_count"], 1);
        assert_eq!(report["snapshot"]["jank_counts"], json!({"render": 3}));
        assert_eq!(report["logs"][0]["event"], "connected");
        assert_eq!(report["logs"][1]["fields"]["private_key"], REDACTED);
    }

    #[test]
    fn writes_only_redacted_jsonl_and_keeps_opted_in_perf_samples() {
        let dir = TempDir::new();
        let path = dir.log_path();
        let mut recorder = DiagnosticRecorder::new(
            DiagnosticConfig {
                record_perf_samples: true,
                max_file_bytes: 512,
                ..config()
            },
            Some(path.clone()),
        );
        assert!(!path.exists());
        recorder
            .record("reconnected", || {
                json!({
                    "password": "disk-secret",
                    "output": "Bearer another-secret",
                })
            })
            .unwrap();
        recorder
            .record_perf_sample(|| FrameLatencyBreakdown {
                decode_us: 29,
                total_us: 29,
                ..FrameLatencyBreakdown::default()
            })
            .unwrap();
        let disk = fs::read_to_string(&path).unwrap();
        assert!(!disk.contains("disk-secret"));
        assert!(!disk.contains("another-secret"));
        let lines: Vec<Value> = disk
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines, recorder.entries.iter().cloned().collect::<Vec<_>>());
        assert_eq!(lines[1]["event"], "frame_latency");
        assert_eq!(lines[1]["fields"]["decode_us"], 29);

        recorder
            .record("too large for disk", || json!({"data": "x".repeat(512)}))
            .unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), disk);
        assert_eq!(recorder.entries.len(), 3);
    }

    #[test]
    fn rotates_at_the_byte_limit_and_replaces_only_the_oldest_archive() {
        let dir = TempDir::new();
        let path = dir.log_path();
        let config = DiagnosticConfig {
            max_file_bytes: 16,
            max_rotated_files: 2,
            ..config()
        };
        let line = |number: u8| format!("{{\"i\":{number}}}\n");
        for number in 1..=7 {
            append_jsonl(&path, line(number).as_bytes(), &config).unwrap();
            if number == 2 {
                assert_eq!(fs::metadata(&path).unwrap().len(), 16);
                assert!(!rotated_path(&path, 1).exists());
            }
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), line(7));
        assert_eq!(
            fs::read_to_string(rotated_path(&path, 1)).unwrap(),
            line(5) + &line(6)
        );
        assert_eq!(
            fs::read_to_string(rotated_path(&path, 2)).unwrap(),
            line(3) + &line(4)
        );
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 3);
    }

    #[test]
    fn with_zero_archives_rollover_keeps_only_the_current_file() {
        let dir = TempDir::new();
        let path = dir.log_path();
        let config = DiagnosticConfig {
            max_file_bytes: 8,
            max_rotated_files: 0,
            ..config()
        };
        append_jsonl(&path, b"{\"i\":1}\n", &config).unwrap();

        #[cfg(unix)]
        let old_reader = fs::File::open(&path).unwrap();
        append_jsonl(&path, b"{\"i\":2}\n", &config).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "{\"i\":2}\n");
        #[cfg(unix)]
        assert_eq!(io::read_to_string(old_reader).unwrap(), "{\"i\":1}\n");
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    #[test]
    fn failed_rotation_preserves_the_active_file_and_the_redacted_ring() {
        let dir = TempDir::new();
        let path = dir.log_path();
        let mut recorder = DiagnosticRecorder::new(
            DiagnosticConfig {
                max_file_bytes: 160,
                max_rotated_files: 1,
                ..config()
            },
            Some(path.clone()),
        );
        recorder
            .record("first", || json!({"message":"a".repeat(52)}))
            .unwrap();
        let first = fs::read(&path).unwrap();
        fs::create_dir(rotated_path(&path, 1)).unwrap();
        assert!(
            recorder
                .record("second", || json!({"passcode":"file-error-secret"}))
                .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), first);
        assert_eq!(recorder.entries[1]["fields"]["passcode"], REDACTED);
        fs::remove_dir(rotated_path(&path, 1)).unwrap();
        recorder.record("retry", || json!(null)).unwrap();
        assert_eq!(fs::read(rotated_path(&path, 1)).unwrap(), first);
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap()["event"],
            "retry"
        );
    }
}
