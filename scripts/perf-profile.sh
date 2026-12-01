#!/usr/bin/env bash
# Runs the Release-optimized (-c release) paced steady-state resource profiler on Apple Silicon:
# - Measures real total M4 CPU%, single-core CPU%, hardware GPU execution time & duty cycle%,
#   Activity Monitor `phys_footprint` RAM (start/peak/end/leak-drift), and P50/P95/P99 frame latency
#   across 1440p@120, 1440p@240 (500 Mbps target), and 4K@120 (500 Mbps target).
# - Also measures idle/active RSS & CPU% of the real Rust `kfrs` signaling+QUIC relay server.
set -euo pipefail

repo_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
tmp_dir="$(mktemp -d "${TMPDIR:-/tmp}/kfr-prof.XXXXXXXX")"
server_pid=""

cleanup() {
    if [[ -n "$server_pid" ]] && kill -0 "$server_pid" 2>/dev/null; then
        kill "$server_pid" 2>/dev/null || true
        wait "$server_pid" 2>/dev/null || true
    fi
    rm -rf "$tmp_dir"
}
trap cleanup EXIT

echo "==> [1/2] Measuring Release Rust kfrs server footprint (HTTP signaling + QUIC BBR relay)"
cargo build --release -p kfr-server --bin kfrs --manifest-path "$repo_dir/Cargo.toml" --quiet
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes \
    -keyout "$tmp_dir/relay.key" -out "$tmp_dir/relay.crt" -days 1 -subj "/CN=localhost" >/dev/null 2>&1
"$repo_dir/target/release/kfrs" \
    --mode all \
    --api-bind 127.0.0.1:14532 \
    --relay-bind 127.0.0.1:14533 \
    --database-url "sqlite://${tmp_dir}/prof.db?mode=rwc" \
    --admin-token "prof-token" \
    --relay-cert "$tmp_dir/relay.crt" \
    --relay-key "$tmp_dir/relay.key" >"$tmp_dir/kfrs.log" 2>&1 &
server_pid=$!

for _ in $(seq 1 40); do
    if curl -fsS http://127.0.0.1:14532/healthz >/dev/null 2>&1; then break; fi
    sleep 0.1
done
# Send 100 quick health/auth requests to warm allocations then sample RSS and CPU%.
for _ in $(seq 1 100); do
    curl -fsS http://127.0.0.1:14532/healthz >/dev/null 2>&1
done
read -r kfrs_cpu kfrs_rss_kb < <(ps -p "$server_pid" -o %cpu=,rss=)
kfrs_rss_mb="$(awk "BEGIN { printf \"%.2f\", ${kfrs_rss_kb}/1024.0 }")"
echo "[PROF-SERVER] kfrs (Release HTTP+QUIC+SQLite): RSS=${kfrs_rss_mb} MiB, CPU=${kfrs_cpu}%"
kill "$server_pid" 2>/dev/null || true
wait "$server_pid" 2>/dev/null || true
server_pid=""

echo "==> [2/2] Running Release macOS paced steady-state CPU / GPU / RAM / 500 Mbps profiler"
swift test -c release --package-path "$repo_dir/apps/macos" --filter MacResourceEfficiencyBenchmarks
