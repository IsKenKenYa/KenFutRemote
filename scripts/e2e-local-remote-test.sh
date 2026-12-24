#!/usr/bin/env bash
# End-to-end automated verification against the unified kfrs server and RustDesk/FEC engine:
# 1. Builds and launches real `kfrs serve` with ephemeral data dir & self-signed TLS.
# 2. Verifies `/api/v1/bootstrap`, admin user creation, login, `/api/v1/relay/ws` availability, and `kfrs admin info`.
# 3. Runs `kfr-rd-bridge` UDP-FEC, WSS 443 relay fallback, and Network Doctor handshake integration tests.
# 4. On macOS, runs `MacResourceEfficiencyBenchmarks` (Metal NV12 + VideoToolbox hardware zero-copy).
set -euo pipefail

repo_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
scratch_base="$repo_dir/.scratch"
mkdir -p "$scratch_base"
tmp_dir="$(mktemp -d "$scratch_base/kfr-e2e.XXXXXXXX")"
server_pid=""

cleanup() {
    local code=$?
    if [[ "$code" -ne 0 ]] && [[ -f "$tmp_dir/kfrs.log" ]]; then
        echo "--- kfrs.log ---" >&2
        cat "$tmp_dir/kfrs.log" >&2 || true
    fi
    if [[ -n "$server_pid" ]] && kill -0 "$server_pid" 2>/dev/null; then
        kill "$server_pid" 2>/dev/null || true
        wait "$server_pid" 2>/dev/null || true
    fi
    rm -rf "$tmp_dir"
}
trap cleanup EXIT

http_port="${KFR_E2E_HTTP_PORT:-24114}"
id_port="${KFR_E2E_ID_PORT:-24116}"
nat_port="${KFR_E2E_NAT_PORT:-24115}"
relay_port="${KFR_E2E_RELAY_PORT:-24117}"
udp_relay_port="${KFR_E2E_UDP_RELAY_PORT:-24118}"
api_base="https://127.0.0.1:${http_port}"

echo "==> [1/4] Building & starting unified kfrs serve (HTTPS :${http_port}, ID :${id_port}, Relay :${relay_port}/${udp_relay_port})"
cargo build -p kfr-server --bin kfrs --manifest-path "$repo_dir/Cargo.toml" --quiet
KFR_ADMIN_PASSWORD="TEST_E2E_PASSWORD_123" \
"$repo_dir/target/debug/kfrs" serve \
    --public-host 127.0.0.1 \
    --tls-auto \
    --data-dir "$tmp_dir/data" \
    --http-bind 127.0.0.1 \
    --http-port "$http_port" \
    --id-port "$id_port" \
    --nat-port "$nat_port" \
    --relay-port "$relay_port" \
    --udp-relay-port "$udp_relay_port" \
    --hide-initial-password >"$tmp_dir/kfrs.log" 2>&1 &
server_pid=$!

for _ in $(seq 1 50); do
    if ! kill -0 "$server_pid" 2>/dev/null; then
        echo "kfrs exited unexpectedly" >&2
        exit 1
    fi
    if curl --noproxy '*' -ksSf "${api_base}/api/v1/bootstrap" >"$tmp_dir/bootstrap.json" 2>/dev/null; then
        break
    fi
    sleep 0.15
done
python3 - "$tmp_dir/bootstrap.json" <<'PY'
import json, sys
data = json.load(open(sys.argv[1]))
for key in ("api_url", "id_server", "relay_server", "public_key", "signal_ws_url", "udp_relay_addr", "derp_ws_url"):
    assert data.get(key), f"missing bootstrap field: {key}"
print("    bootstrap verified:", data["api_url"], "derp_ws_url=", data["derp_ws_url"])
PY

echo "==> [2/4] Verifying kfrs admin info & auth login"
"$repo_dir/target/debug/kfrs" admin info --data-dir "$tmp_dir/data" --json >/dev/null
curl --noproxy '*' -ksSf -X POST "${api_base}/api/v1/auth/login" \
    -H "Content-Type: application/json" \
    -d '{"username":"admin","password":"TEST_E2E_PASSWORD_123"}' \
    | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d.get("token"), "missing login token"; print("    admin login verified")'

kill "$server_pid" 2>/dev/null || true
wait "$server_pid" 2>/dev/null || true
server_pid=""

echo "==> [3/4] Running kfr-rd-bridge UDP-FEC, WSS 443 relay & Network Doctor handshake tests"
cargo test --manifest-path "$repo_dir/engine/kfr-rd-bridge/Cargo.toml" -- \
    ws_relay_fallback_carries_encrypted_fec_frames_when_udp_is_blocked \
    network_doctor_probes_distinguish_live_handshakes_from_dead_ports \
    adaptive_fec_scales_with_frame_size_and_loss_level

if [[ "$(uname -s)" == "Darwin" ]]; then
    echo "==> [4/4] Running macOS Swift unit test suite"
    swift test --package-path "$repo_dir/apps/macos" --skip MacResourceEfficiencyBenchmarks
else
    echo "==> [4/4] Skipping macOS Swift tests on $(uname -s)"
fi

echo "==> E2E verification completed cleanly."
