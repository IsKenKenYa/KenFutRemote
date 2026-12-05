use std::env;
use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use clap::{Parser, Subcommand, error::ErrorKind};
use kfr_core::diagnostics::redact_secrets;
use kfr_core::extensions::p2p::{PeerCandidate, rank_candidates};
use kfr_core::extensions::port_forward::{FORBIDDEN_ADMIN_PORT, validate_port};
use kfr_core::extensions::terminal::pty::{PtySession, PtySpawnConfig, default_shell};
use kfr_protocol::PROTOCOL_VERSION;
use kfr_protocol::extensions::sidecar::TerminalOpenRequest;

mod probe;
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Debug, Parser)]
#[command(version, about = "KenFutRemote command-line interface")]
struct Cli {
    /// Emit a JSON envelope for command results and argument errors.
    #[arg(long, global = true)]
    json: bool,
    /// Allow starting another remote session from within a remote session.
    #[arg(long, global = true)]
    allow_nested: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    Status,
    Device {
        #[command(subcommand)]
        command: DeviceCommand,
    },
    /// 启动或探测本地真实 PTY 终端会话。
    Term {
        #[arg(long)]
        cmd: Option<String>,
        #[arg(long, default_value_t = 120)]
        cols: u16,
        #[arg(long, default_value_t = 36)]
        rows: u16,
    },
    McpObserve,
    /// Redact secrets from diagnostic text read on stdin.
    DiagRedact,
    /// Rank a JSON array of {address, kind} peer candidates read on stdin.
    P2pRank,
    /// 验证指定 SPKI 的单端口认证与媒体 TLS 握手。
    Probe {
        #[arg(long)]
        endpoint: String,
        #[arg(long)]
        expect_spki: String,
    },
    /// Check whether a port is eligible for TCP forwarding.
    PortCheck {
        port: u16,
    },
}

#[derive(Debug, Subcommand)]
enum DeviceCommand {
    List,
    Connect { device_id: String },
    Disconnect { device_id: String },
}

#[derive(Serialize)]
struct Envelope {
    success: bool,
    data: Option<Value>,
    error: Option<CommandError>,
    timestamp: u64,
}

#[derive(Serialize)]
struct CommandError {
    code: &'static str,
    message: &'static str,
}

enum CommandOutcome {
    Ok(Value),
    Err(CommandError),
    ErrWithData(CommandError, Value),
}

impl From<Result<Value, CommandError>> for CommandOutcome {
    fn from(res: Result<Value, CommandError>) -> Self {
        match res {
            Ok(v) => Self::Ok(v),
            Err(e) => Self::Err(e),
        }
    }
}

impl Envelope {
    fn from_outcome(outcome: CommandOutcome, timestamp: u64) -> Self {
        match outcome {
            CommandOutcome::Ok(data) => Self {
                success: true,
                data: Some(data),
                error: None,
                timestamp,
            },
            CommandOutcome::Err(error) => Self {
                success: false,
                data: None,
                error: Some(error),
                timestamp,
            },
            CommandOutcome::ErrWithData(error, data) => Self {
                success: false,
                data: Some(data),
                error: Some(error),
                timestamp,
            },
        }
    }
}

fn execute(cli: &Cli, in_mux: Option<&OsStr>, input: impl Read) -> CommandOutcome {
    let opens_session = matches!(
        cli.command,
        Command::Term { .. }
            | Command::Device {
                command: DeviceCommand::Connect { .. },
            }
    );
    if opens_session && !cli.allow_nested && in_mux == Some(OsStr::new("1")) {
        return CommandOutcome::Err(CommandError {
            code: "nested_session",
            message: "Nested remote sessions are disabled; use --allow-nested to override.",
        });
    }
    match cli.command {
        Command::Term {
            ref cmd,
            cols,
            rows,
        } => execute_term(cmd.as_deref(), cols, rows, cli.allow_nested, in_mux),
        _ => execute_simple(cli, input).into(),
    }
}

fn execute_simple(cli: &Cli, input: impl Read) -> Result<Value, CommandError> {
    match cli.command {
        Command::Status => {
            let ipc_available = kfr_core::local_ipc_client::probe_local_ipc_available(None);
            Ok(json!({"protocol_version": PROTOCOL_VERSION, "ipc_available": ipc_available}))
        }
        Command::DiagRedact => {
            const MAX_STDIN_BYTES: u64 = 1024 * 1024;
            let mut raw = Vec::new();
            input
                .take(MAX_STDIN_BYTES + 1)
                .read_to_end(&mut raw)
                .map_err(|_| CommandError {
                    code: "invalid_input",
                    message: "Expected UTF-8 diagnostic text on stdin.",
                })?;
            if raw.len() as u64 > MAX_STDIN_BYTES {
                return Err(CommandError {
                    code: "input_too_large",
                    message: "Diagnostic stdin input exceeds the 1 MiB safety limit.",
                });
            }
            let text = String::from_utf8(raw).map_err(|_| CommandError {
                code: "invalid_input",
                message: "Expected UTF-8 diagnostic text on stdin.",
            })?;
            Ok(json!({"redacted": redact_secrets(&text)}))
        }
        Command::P2pRank => {
            const MAX_CANDIDATES_BYTES: u64 = 256 * 1024;
            let mut raw = Vec::new();
            input
                .take(MAX_CANDIDATES_BYTES + 1)
                .read_to_end(&mut raw)
                .map_err(|_| CommandError {
                    code: "invalid_candidates",
                    message: "Expected a JSON array of peer candidates on stdin.",
                })?;
            if raw.len() as u64 > MAX_CANDIDATES_BYTES {
                return Err(CommandError {
                    code: "input_too_large",
                    message: "Candidate JSON input exceeds the 256 KiB safety limit.",
                });
            }
            let mut candidates: Vec<PeerCandidate> =
                serde_json::from_slice(&raw).map_err(|_| CommandError {
                    code: "invalid_candidates",
                    message: "Expected a JSON array of peer candidates on stdin.",
                })?;
            rank_candidates(&mut candidates);
            Ok(json!({"candidates": candidates}))
        }
        Command::Probe { ref endpoint, ref expect_spki } => probe::execute(endpoint, expect_spki),
        Command::PortCheck { port } => Ok(json!({
            "port": port,
            "allowed": validate_port(port).is_ok(),
            "forbidden_admin_port": FORBIDDEN_ADMIN_PORT,
        })),
        _ => Err(CommandError {
            code: "not_implemented",
            message: "This command requires local IPC, which is not wired up yet.",
        }),
    }
}

fn execute_term(
    cmd: Option<&str>,
    cols: u16,
    rows: u16,
    allow_nested: bool,
    in_mux: Option<&OsStr>,
) -> CommandOutcome {
    if !(1..=512).contains(&cols) || !(1..=512).contains(&rows) {
        return CommandOutcome::Err(CommandError {
            code: "invalid_dimensions",
            message: "Terminal cols and rows must be in 1..=512.",
        });
    }
    let shell = default_shell();
    let Some(command_line) = cmd else {
        return CommandOutcome::Ok(json!({
            "pty_ready": true,
            "shell": shell,
            "cols": cols,
            "rows": rows,
        }));
    };

    let args = if cfg!(windows) {
        vec!["/C".to_owned(), command_line.to_owned()]
    } else {
        vec!["-c".to_owned(), command_line.to_owned()]
    };
    let cfg = PtySpawnConfig {
        request: TerminalOpenRequest {
            session_id: format!("cli-{}", unix_timestamp()),
            cols,
            rows,
            allow_nested: allow_nested || in_mux != Some(OsStr::new("1")),
        },
        program: Some(shell.clone()),
        args,
        inherited_mux_env: in_mux.and_then(|v| v.to_str()).map(str::to_owned),
    };
    let mut session = match PtySession::spawn(cfg) {
        Ok(s) => s,
        Err(_) => {
            return CommandOutcome::Err(CommandError {
                code: "pty_spawn_failed",
                message: "Failed to spawn local PTY session.",
            });
        }
    };
    let mut output = Vec::new();
    let mut exit_code: Option<i32> = None;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        let chunk = session.read_output_timeout(std::time::Duration::from_millis(80));
        output.extend_from_slice(&chunk);
        if let Ok(Some(exit)) = session.poll_exit() {
            exit_code = Some(exit.code);
            output.extend_from_slice(&session.drain_output());
            break;
        }
    }
    let _ = session.close();
    match exit_code {
        Some(0) => CommandOutcome::Ok(json!({
            "pty_ready": true,
            "shell": shell,
            "cols": cols,
            "rows": rows,
            "exit_code": 0,
            "timed_out": false,
            "output": String::from_utf8_lossy(&output),
        })),
        Some(code) => CommandOutcome::ErrWithData(
            CommandError {
                code: "command_failed",
                message: "PTY command exited with a non-zero status code.",
            },
            json!({
                "shell": shell,
                "cols": cols,
                "rows": rows,
                "exit_code": code,
                "timed_out": false,
                "output": String::from_utf8_lossy(&output),
            }),
        ),
        None => CommandOutcome::ErrWithData(
            CommandError {
                code: "command_timeout",
                message: "PTY command timed out before exiting.",
            },
            json!({
                "shell": shell,
                "cols": cols,
                "rows": rows,
                "exit_code": Value::Null,
                "timed_out": true,
                "output": String::from_utf8_lossy(&output),
            }),
        ),
    }
}

fn unix_timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

fn write_json(envelope: &Envelope) -> Result<()> {
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, envelope)?;
    writeln!(out)?;
    Ok(())
}

fn main() -> Result<ExitCode> {
    let args: Vec<_> = env::args_os().collect();
    let cli = match Cli::try_parse_from(&args) {
        Ok(cli) => cli,
        Err(error) => {
            let json_requested = args
                .iter()
                .skip(1)
                .take_while(|arg| *arg != "--")
                .any(|arg| arg == "--json");
            if json_requested
                && !matches!(
                    error.kind(),
                    ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
                )
            {
                write_json(&Envelope::from_outcome(
                    CommandOutcome::Err(CommandError {
                        code: "invalid_arguments",
                        message: "Invalid command arguments. See --help for usage.",
                    }),
                    unix_timestamp(),
                ))?;
                return Ok(ExitCode::from(2));
            }
            error.print()?;
            return Ok(ExitCode::from(error.exit_code() as u8));
        }
    };
    let in_mux = env::var_os("KFR_IN_MUX");
    let envelope = Envelope::from_outcome(
        execute(&cli, in_mux.as_deref(), io::stdin().lock()),
        unix_timestamp(),
    );
    if cli.json {
        write_json(&envelope)?;
    } else if let Some(error) = &envelope.error {
        if let Some(output) = envelope
            .data
            .as_ref()
            .and_then(|d| d.get("output"))
            .and_then(|v| v.as_str())
            && !output.is_empty()
        {
            print!("{output}");
        }
        eprintln!("{}: {}", error.code, error.message);
    } else if let Some(data) = &envelope.data {
        match cli.command {
            Command::Status => {
                let ipc_ok = data["ipc_available"].as_bool().unwrap_or(false);
                println!(
                    "KenFutRemote protocol v{PROTOCOL_VERSION}; local IPC is {}.",
                    if ipc_ok { "available" } else { "unavailable" }
                );
            }
            Command::DiagRedact => {
                print!("{}", data["redacted"].as_str().expect("redacted text"));
            }
            _ => println!("{data}"),
        }
    }
    Ok(if envelope.success {
        ExitCode::SUCCESS
    } else if let Some(code) = envelope
        .data
        .as_ref()
        .and_then(|d| d.get("exit_code"))
        .and_then(|v| v.as_i64())
        .filter(|&c| (1..=255).contains(&c))
    {
        ExitCode::from(code as u8)
    } else {
        ExitCode::FAILURE
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn dispatch(args: &[&str], in_mux: Option<&str>) -> Envelope {
        dispatch_with_input(args, in_mux, "")
    }

    fn dispatch_with_input(args: &[&str], in_mux: Option<&str>, input: &str) -> Envelope {
        let cli =
            Cli::try_parse_from(std::iter::once("kfr-cli").chain(args.iter().copied())).unwrap();
        Envelope::from_outcome(execute(&cli, in_mux.map(OsStr::new), input.as_bytes()), 42)
    }

    #[test]
    fn stable_json_envelope_has_all_fields_on_success_and_error() {
        let success = serde_json::to_value(dispatch(&["status", "--json"], None)).unwrap();
        assert_eq!(success["success"], json!(true));
        assert_eq!(success["error"], json!(null));
        assert_eq!(success["timestamp"], json!(42));
        assert_eq!(success["data"]["protocol_version"], json!(PROTOCOL_VERSION));
        assert!(success["data"]["ipc_available"].is_boolean());
        let error = serde_json::to_value(dispatch(&["--json", "mcp-observe"], None)).unwrap();
        assert_eq!(
            error,
            json!({
                "success": false,
                "data": null,
                "error": {
                    "code": "not_implemented",
                    "message": "This command requires local IPC, which is not wired up yet."
                },
                "timestamp": 42
            })
        );
    }

    #[test]
    fn only_session_entry_is_blocked_and_the_override_is_explicit() {
        assert_eq!(
            dispatch(&["term"], Some("1")).error.unwrap().code,
            "nested_session"
        );
        assert!(dispatch(&["term"], Some("0")).success);
        assert!(dispatch(&["term", "--allow-nested"], Some("1")).success);

        let connect = &["device", "connect", "host"][..];
        assert_eq!(
            dispatch(connect, Some("1")).error.unwrap().code,
            "nested_session"
        );
        assert_eq!(
            dispatch(connect, Some("0")).error.unwrap().code,
            "not_implemented"
        );
        let args = [connect, &["--allow-nested"]].concat();
        assert_eq!(
            dispatch(&args, Some("1")).error.unwrap().code,
            "not_implemented"
        );
        assert!(dispatch(&["status"], Some("1")).success);
        for command in [
            &["device", "list"][..],
            &["device", "disconnect", "host"],
            &["mcp-observe"],
        ] {
            assert_eq!(
                dispatch(command, Some("1")).error.unwrap().code,
                "not_implemented"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn term_executes_command_in_real_pty_and_returns_output() {
        let env = dispatch(&["term", "--cmd", "echo KFR_CLI_PTY_OK"], None);
        assert!(env.success);
        let data = env.data.unwrap();
        assert_eq!(data["exit_code"], 0);
        let output = data["output"].as_str().unwrap_or_default().to_owned();
        assert!(output.contains("KFR_CLI_PTY_OK"), "got output: {output:?}");

        let failed = dispatch(&["term", "--cmd", "echo KFR_ERR_OUT && false"], None);
        assert!(!failed.success);
        let err = failed.error.unwrap();
        assert_eq!(err.code, "command_failed");
        let details = failed.data.unwrap();
        assert_eq!(details["exit_code"], 1);
        assert!(
            details["output"]
                .as_str()
                .unwrap_or_default()
                .contains("KFR_ERR_OUT")
        );
    }

    #[test]
    fn utilities_return_redacted_text_ranked_candidates_and_port_policy() {
        let redacted = dispatch_with_input(&["diag-redact", "--json"], None, "password=secret");
        assert_eq!(
            redacted.data.unwrap(),
            json!({"redacted": "password=[REDACTED]"})
        );

        let fallback = json!({"address": "8.8.8.8:443", "kind": "tls443_fallback"});
        let lan = json!({"address": "192.168.1.10:22", "kind": "host"});
        let input = json!([fallback, lan]).to_string();
        let ranked = dispatch_with_input(&["p2p-rank", "--json"], None, &input);
        assert_eq!(ranked.data.unwrap(), json!({"candidates": [lan, fallback]}));
        let malformed = dispatch_with_input(&["p2p-rank", "--json"], None, "{}");
        assert_eq!(malformed.error.unwrap().code, "invalid_candidates");

        for (port, allowed) in [(0, false), (FORBIDDEN_ADMIN_PORT, false), (22, true)] {
            let result = dispatch(&["port-check", "--json", &port.to_string()], None);
            assert_eq!(
                result.data.unwrap(),
                json!({"port": port, "allowed": allowed, "forbidden_admin_port": FORBIDDEN_ADMIN_PORT}),
            );
        }
    }
}
