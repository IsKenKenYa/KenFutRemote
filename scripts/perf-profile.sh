#!/usr/bin/env bash
# Runs the Release-optimized paced steady-state resource profiler on Apple Silicon:
# 1. Measures Release Rust `kfrs serve` RSS & CPU% under sustained bootstrap traffic.
# 2. Runs `MacResourceEfficiencyBenchmarks` (Metal NV12 + VideoToolbox hardware zero-copy
#    across 1440p@120, 1440p@240, and 4K@120).
set -euo pipefail

repo_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
scratch_base="$repo_dir/.scratch"
mkdir -p "$scratch_base"
tmp_dir="$(mktemp -d "$scratch_base/kfr-prof.XXXXXXXX")"
server_pid=""

cleanup() {
    if [[ -n "$server_pid" ]] && kill -0 "$server_pid" 2>/dev/null; then
        kill "$server_pid" 2>/dev/null || true
        wait "$server_pid" 2>/dev/null || true
    fi
    rm -rf "$tmp_dir"
}
trap cleanup EXIT

http_port="${KFR_PROF_HTTP_PORT:-24514}"
id_port="${KFR_PROF_ID_PORT:-24516}"
nat_port="${KFR_PROF_NAT_PORT:-24515}"
relay_port="${KFR_PROF_RELAY_PORT:-24517}"
udp_relay_port="${KFR_PROF_UDP_RELAY_PORT:-24518}"

echo "==> [1/2] Measuring Release Rust kfrs server footprint (HTTPS + ID + TCP/UDP/WSS Relay + SQLite)"
cargo build --release -p kfr-server --bin kfrs --manifest-path "$repo_dir/Cargo.toml" --quiet
KFR_ADMIN_PASSWORD="TEST_PROF_PASSWORD_123" \
"$repo_dir/target/release/kfrs" serve \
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
    if curl --noproxy '*' -ksSf "https://127.0.0.1:${http_port}/api/v1/bootstrap" >/dev/null 2>&1; then break; fi
    sleep 0.1
done
for _ in $(seq 1 100); do
    curl --noproxy '*' -ksSf "https://127.0.0.1:${http_port}/api/v1/bootstrap" >/dev/null 2>&1
done
read -r kfrs_cpu kfrs_rss_kb < <(ps -p "$server_pid" -o %cpu=,rss=)
kfrs_rss_mb="$(awk "BEGIN { printf \"%.2f\", ${kfrs_rss_kb}/1024.0 }")"
echo "[PROF-SERVER] kfrs (Release HTTPS+Rendezvous+Relay+SQLite): RSS=${kfrs_rss_mb} MiB, CPU=${kfrs_cpu}%"
kill "$server_pid" 2>/dev/null || true
wait "$server_pid" 2>/dev/null || true
server_pid=""

echo "==> [2/2] Running Release macOS paced steady-state CPU / GPU / RAM / 500 Mbps profiler"
swift test -c release --package-path "$repo_dir/apps/macos" --filter MacResourceEfficiencyBenchmarks
