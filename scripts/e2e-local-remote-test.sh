#!/usr/bin/env bash
# End-to-end automated simulation of KenFutRemote remote connection:
# 1. Generates ephemeral TLS cert/key and launches real `kfr-server --mode all` (HTTP signaling + QUIC BBR relay + SQLite).
# 2. Exercises operator auth enforcement, multi-tenant users/devices, friend sharing ACL, and cross-user isolation.
# 3. Performs real Ed25519 device presence auth + Offer/Answer signaling + dual QUIC RelayTicket issuance.
# 4. Runs macOS Metal NV12 (>=240 FPS) + VideoToolbox HEVC (500 Mbps / 240 FPS) hardware zero-copy benchmarks.
set -euo pipefail

repo_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
tmp_dir="$(mktemp -d "${TMPDIR:-/tmp}/kfr-e2e.XXXXXXXX")"
server_pid=""

cleanup() {
    local code=$?
    if [[ "$code" -ne 0 ]] && [[ -f "$tmp_dir/kfr-server.log" ]]; then
        echo "--- kfr-server.log ---" >&2
        cat "$tmp_dir/kfr-server.log" >&2 || true
    fi
    if [[ -n "$server_pid" ]] && kill -0 "$server_pid" 2>/dev/null; then
        kill "$server_pid" 2>/dev/null || true
        wait "$server_pid" 2>/dev/null || true
    fi
    rm -rf "$tmp_dir"
}
trap cleanup EXIT

api_port="${KFR_E2E_API_PORT:-14432}"
relay_port="${KFR_E2E_RELAY_PORT:-14433}"
admin_token="kfr-e2e-admin-$(openssl rand -hex 8)"
api_base="http://127.0.0.1:${api_port}"

echo "==> [1/5] Generating ephemeral TLS cert for kfr-server QUIC relay"
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes \
    -keyout "$tmp_dir/relay.key" \
    -out "$tmp_dir/relay.crt" \
    -days 1 -subj "/CN=localhost" \
    -addext "subjectAltName=DNS:localhost,IP:127.0.0.1" >/dev/null 2>&1

echo "==> [2/5] Building & starting real kfr-server (kfrs: HTTP :${api_port} + QUIC Relay :${relay_port})"
cargo build -p kfr-server --bin kfrs --manifest-path "$repo_dir/Cargo.toml" --quiet
"$repo_dir/target/debug/kfrs" \
    --mode all \
    --api-bind "127.0.0.1:${api_port}" \
    --relay-bind "127.0.0.1:${relay_port}" \
    --database-url "sqlite://${tmp_dir}/kfr-e2e.db?mode=rwc" \
    --admin-token "$admin_token" \
    --relay-cert "$tmp_dir/relay.crt" \
    --relay-key "$tmp_dir/relay.key" >"$tmp_dir/kfr-server.log" 2>&1 &
server_pid=$!

for _ in $(seq 1 40); do
    if curl -fsS "${api_base}/healthz" >/dev/null 2>&1; then
        break
    fi
    sleep 0.15
done
curl -fsS "${api_base}/healthz" | grep -qx "ok"
echo "    kfr-server healthy (PID ${server_pid})"

echo "==> [3/5] Simulating multi-tenant users, 240Hz host/client devices, ACL & Ed25519 signaling + QUIC RelayTickets"
swift - "$api_base" "$admin_token" <<'SWIFT'
import CryptoKit
import Foundation

let apiBase = CommandLine.arguments[1]
let adminToken = CommandLine.arguments[2]

struct HttpResult {
    let status: Int
    let body: Data
}

func request(
    _ method: String,
    _ path: String,
    bearer: String? = nil,
    json: Any? = nil
) throws -> HttpResult {
    let url = URL(string: apiBase + path)!
    var req = URLRequest(url: url)
    req.httpMethod = method
    if let bearer {
        req.setValue("Bearer \(bearer)", forHTTPHeaderField: "Authorization")
    }
    if let json {
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.httpBody = try JSONSerialization.data(withJSONObject: json)
    }
    let sem = DispatchSemaphore(value: 0)
    var outStatus = -1
    var outData = Data()
    var outErr: Error?
    URLSession.shared.dataTask(with: req) { data, resp, err in
        outStatus = (resp as? HTTPURLResponse)?.statusCode ?? -1
        outData = data ?? Data()
        outErr = err
        sem.signal()
    }.resume()
    sem.wait()
    if let outErr { throw outErr }
    return HttpResult(status: outStatus, body: outData)
}

func hex(_ data: Data) -> String {
    data.map { String(format: "%02x", $0) }.joined()
}

func assertOk(_ cond: Bool, _ msg: String) {
    if !cond {
        fputs("ASSERT FAILED: \(msg)\n", stderr)
        exit(1)
    }
}

// 1) Verify operator bearer token enforcement.
let unauth = try request("GET", "/api/v1/devices?user_id=user-owner")
assertOk(unauth.status == 401, "Expected 401 without admin token, got \(unauth.status)")

// 2) Create owner, friend, and stranger users in default tenant.
for (uid, name, role) in [
    ("user-owner", "owner", "tenant_admin"),
    ("user-friend", "friend", "member"),
    ("user-stranger", "stranger", "member"),
] {
    let r = try request("POST", "/api/v1/users", bearer: adminToken, json: [
        "id": uid,
        "tenant_id": "default",
        "username": name,
        "role": role,
        "created_at_unix": 0,
        "password_hash": "argon2id-e2e-placeholder",
    ])
    assertOk(r.status == 201, "Create user \(uid) failed: \(r.status) \(String(data: r.body, encoding: .utf8) ?? "")")
}

// 3) Register simulated Windows 240Hz Host + macOS Client with real Ed25519 keys.
let hostKey = Curve25519.Signing.PrivateKey()
let clientKey = Curve25519.Signing.PrivateKey()
let hostPubHex = hex(hostKey.publicKey.rawRepresentation)
let clientPubHex = hex(clientKey.publicKey.rawRepresentation)

for (devId, ownerId, name, platform, pubHex) in [
    ("dev-win-240hz", "user-owner", "Windows RTX 4090 (240Hz Sim)", "windows", hostPubHex),
    ("dev-mac-client", "user-friend", "Mac mini Client (Sim)", "macos", clientPubHex),
] {
    let r = try request("POST", "/api/v1/devices", bearer: adminToken, json: [
        "id": devId,
        "tenant_id": "default",
        "owner_user_id": ownerId,
        "display_name": name,
        "platform": platform,
        "public_key_ed25519": pubHex,
        "last_observed_addr": NSNull(),
        "last_seen_unix": 0,
        "created_at_unix": 0,
    ])
    assertOk(r.status == 201, "Register device \(devId) failed: \(r.status) \(String(data: r.body, encoding: .utf8) ?? "")")
}

// 4) Grant friend share with 50 Mbps relay cap and verify multi-tenant ACL isolation.
let shareRes = try request("PUT", "/api/v1/devices/dev-win-240hz/shares", bearer: adminToken, json: [
    "id": "share-owner-to-friend",
    "device_id": "dev-win-240hz",
    "owner_user_id": "user-owner",
    "grantee_user_id": "user-friend",
    "permission": "control",
    "max_relay_bitrate_kbps": 50_000,
    "expires_at_unix": NSNull(),
    "created_at_unix": 0,
])
assertOk(shareRes.status == 200, "Upsert share failed: \(shareRes.status)")

let friendListRes = try request("GET", "/api/v1/devices?user_id=user-friend", bearer: adminToken)
let friendDevices = try JSONSerialization.jsonObject(with: friendListRes.body) as! [[String: Any]]
assertOk(friendDevices.count == 2, "Friend should see own + shared device (2), got \(friendDevices.count)")

let strangerAccessRes = try request("POST", "/api/v1/access-check", bearer: adminToken, json: [
    "requesting_user_id": "user-stranger",
    "device_id": "dev-win-240hz",
])
let strangerAccess = try JSONSerialization.jsonObject(with: strangerAccessRes.body) as! [String: Any]
assertOk((strangerAccess["allowed"] as? Bool) == false, "Stranger must be denied access")

// 5) Authenticate both devices with Ed25519 signed challenge-response.
func authenticateDevice(
    deviceId: String,
    key: Curve25519.Signing.PrivateKey,
    candidates: [String]
) throws -> String {
    let pubHex = hex(key.publicKey.rawRepresentation)
    let chRes = try request("POST", "/api/v1/signal/challenge", json: [
        "type": "request_challenge",
        "device_id": deviceId,
        "public_key_ed25519": pubHex,
    ])
    assertOk(chRes.status == 200, "Challenge failed for \(deviceId): \(chRes.status)")
    let chObj = try JSONSerialization.jsonObject(with: chRes.body) as! [String: Any]
    let nonce = chObj["nonce_hex"] as! String
    let exp = (chObj["expires_at_unix"] as! NSNumber).int64Value

    // Exact canonical envelope matching `kfr_server::signal::challenge_envelope`.
    let envelope: [Any] = [
        "kfr-device-presence-v1",
        deviceId,
        nonce,
        exp,
        candidates,
    ]
    let payload = try JSONSerialization.data(withJSONObject: envelope, options: [.withoutEscapingSlashes])
    let sig = try key.signature(for: payload)

    let verRes = try request("POST", "/api/v1/signal/verify", json: [
        "type": "verify_challenge",
        "device_id": deviceId,
        "nonce_hex": nonce,
        "signature_ed25519_hex": hex(sig),
        "lan_candidates": candidates,
    ])
    assertOk(verRes.status == 200, "Verify failed for \(deviceId): \(verRes.status) \(String(data: verRes.body, encoding: .utf8) ?? "")")
    let tokenObj = try JSONSerialization.jsonObject(with: verRes.body) as! [String: Any]
    return tokenObj["token"] as! String
}

let hostToken = try authenticateDevice(deviceId: "dev-win-240hz", key: hostKey, candidates: ["127.0.0.1:47989"])
let clientToken = try authenticateDevice(deviceId: "dev-mac-client", key: clientKey, candidates: ["127.0.0.1:53000"])

// 6) Client sends Offer -> Host polls -> Host answers -> both receive signed QUIC RelayTickets.
let sessionId = "sess-e2e-240hz"
let offerRes = try request("POST", "/api/v1/signal/offer", bearer: clientToken, json: [
    "type": "session_offer",
    "session_id": sessionId,
    "from_user_id": "user-friend",
    "from_device_id": "dev-mac-client",
    "target_device_id": "dev-win-240hz",
    "candidate_addrs": ["127.0.0.1:53000"],
])
assertOk(offerRes.status == 204, "Offer failed: \(offerRes.status) \(String(data: offerRes.body, encoding: .utf8) ?? "")")

let hostEventsRes = try request("POST", "/api/v1/signal/events", bearer: hostToken, json: ["device_id": "dev-win-240hz"])
let hostEvents = try JSONSerialization.jsonObject(with: hostEventsRes.body) as! [[String: Any]]
assertOk(hostEvents.count == 1, "Host should receive 1 offer event, got \(hostEvents.count)")

let answerRes = try request("POST", "/api/v1/signal/answer", bearer: hostToken, json: [
    "device_id": "dev-win-240hz",
    "message": [
        "type": "session_answer",
        "session_id": sessionId,
        "accepted": true,
        "candidate_addrs": ["127.0.0.1:47989"],
        "reject_reason": NSNull(),
    ],
])
assertOk(answerRes.status == 204, "Answer failed: \(answerRes.status) \(String(data: answerRes.body, encoding: .utf8) ?? "")")

let clientEventsRes = try request("POST", "/api/v1/signal/events", bearer: clientToken, json: ["device_id": "dev-mac-client"])
let clientEvents = try JSONSerialization.jsonObject(with: clientEventsRes.body) as! [[String: Any]]
let clientMessages = clientEvents.compactMap { $0["message"] as? [String: Any] }
let clientAnswerMsg = clientMessages.first { ($0["type"] as? String) == "session_answer" }
let clientTicketMsg = clientMessages.first { ($0["type"] as? String) == "relay_ticket_issued" }
assertOk(clientAnswerMsg != nil, "Client must receive session_answer")
assertOk(clientTicketMsg != nil, "Client must receive issued QUIC RelayTicket")

let hostPostAnswerRes = try request("POST", "/api/v1/signal/events", bearer: hostToken, json: ["device_id": "dev-win-240hz"])
let hostPostEvents = try JSONSerialization.jsonObject(with: hostPostAnswerRes.body) as! [[String: Any]]
let hostTicketMsg = hostPostEvents.compactMap { $0["message"] as? [String: Any] }.first { ($0["type"] as? String) == "relay_ticket_issued" }
assertOk(hostTicketMsg != nil, "Host must also receive issued QUIC RelayTicket")

let maxBitrate = (clientTicketMsg?["max_bitrate_kbps"] as? NSNumber)?.intValue ?? 0
assertOk(maxBitrate == 50_000, "Expected enforced friend relay cap 50_000 kbps, got \(maxBitrate)")

print("    PASS: Operator Auth (401), Multi-Tenant ACL, Ed25519 Challenge/Verify, Offer/Answer, Dual QUIC RelayTickets (cap=\(maxBitrate) kbps)")
SWIFT

echo "==> [4/5] Building Release libkfr_core.dylib & running macOS Metal NV12 (>=240 FPS) + VideoToolbox HEVC (500 Mbps / 240 FPS) hardware benchmarks"
cargo build --release -p kfr-core --lib --manifest-path "$repo_dir/Cargo.toml" --quiet
swift test --package-path "$repo_dir/apps/macos"

echo "==> [5/5] All simulated remote connection & hardware pipeline checks PASSED!"
