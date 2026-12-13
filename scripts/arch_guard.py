import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
MAX_FIRST_PARTY_LOC = 1500
FIRST_PARTY_DIRS = [
    "crates/kfr-server/src",
    "engine/kfr-moonlight/src",
    "engine/kfr-rd-bridge/src",
    "apps/macos/Sources",
    "apps/windows",
]

# macOS 通过 session_fs_call 发送文件，Windows 使用专用入口。
PLATFORM_OPTIONAL_MACOS = {"kfr_rd_session_send_files_json"}

SECRET_NEEDLES = [
    "101.96.229.199",
    "47.97.56.207",
    "kfrdeploy",
    "lhy-kfr",
    "kfw-demo",
]

errors = []
warnings = []


def read_text(path: pathlib.Path) -> str:
    return path.read_text(encoding="utf-8", errors="ignore")


def strip_test_code(rust_src: str) -> str:
    marker = re.search(r"^\s*#\[cfg\(test\)\]", rust_src, re.MULTILINE)
    return rust_src[: marker.start()] if marker else rust_src


def check_file_sizes() -> None:
    for rel_dir in FIRST_PARTY_DIRS:
        base = ROOT / rel_dir
        if not base.exists():
            continue
        for path in base.rglob("*"):
            if path.suffix not in {".rs", ".swift", ".cs"} or not path.is_file():
                continue
            lines = read_text(path).splitlines()
            loc = sum(
                1
                for line in lines
                if line.strip() and not line.strip().startswith(("//", "/*", "*"))
            )
            if loc >= MAX_FIRST_PARTY_LOC:
                errors.append(
                    f"[LOC] {path.relative_to(ROOT)} has {loc} LOC (must be under {MAX_FIRST_PARTY_LOC})"
                )


def check_anti_fake_wiring() -> None:
    session_ui = read_text(ROOT / "engine/kfr-rd-bridge/src/session_ui.rs")
    if re.search(r'"fec_recovery_rate"\s*:\s*0\.0\b', strip_test_code(session_ui)):
        errors.append(
            "[FAKE_TELEMETRY] Hardcoded '\"fec_recovery_rate\": 0.0' found in session_ui.rs"
        )

    prod_rust = []
    for rel_dir in ["engine/kfr-rd-bridge/src", "engine/rustdesk/src"]:
        for path in (ROOT / rel_dir).rglob("*.rs"):
            if path.name in {"tests.rs", "udp_channel_tests.rs"} or "tests/" in str(path):
                continue
            prod_rust.append((path, strip_test_code(read_text(path))))

    required_prod_symbols = {
        "ws_signal_client::start_process": "ws_signal_client must start in production init/service",
        "kfr_video::register": "UDP-FEC video opener must register with librustdesk",
        "HostVideo": "Host must wire KFR UDP-FEC video diversion",
        "kfr_stream_profile": "Client must invoke kfr_stream_profile for real routes",
        "usb_wired::enumerate": "USB-Wired enumeration must run in production",
    }
    combined = "\n".join(text for _, text in prod_rust)
    for symbol, reason in required_prod_symbols.items():
        if symbol not in combined:
            errors.append(f"[DEAD_WIRING] Missing production reference '{symbol}': {reason}")


def check_c_abi_closure() -> None:
    header = read_text(ROOT / "engine/kfr-rd-bridge/include/kfr_rd_bridge.h")
    header_fns = sorted(set(re.findall(r"\b(kfr_rd_[a-z0-9_]+)\s*\(", header)))
    if not header_fns:
        errors.append("[ABI] Could not parse kfr_rd_* functions from kfr_rd_bridge.h")
        return

    ffi_rs = read_text(ROOT / "engine/kfr-rd-bridge/src/ffi.rs")
    for fn in header_fns:
        if f"fn {fn}" not in ffi_rs:
            errors.append(f"[ABI] Header declares '{fn}' but ffi.rs does not export it")

    macos_bridge = "\n".join(
        read_text(p)
        for p in (ROOT / "apps/macos/Sources/KenFutRemoteMac/Bridge").glob("*.swift")
    )
    macos_bindings = set(re.findall(r"\bkfr_rd_[a-z0-9_]+\b", macos_bridge))
    macos_bindings.update(
        f"kfr_rd_{name}"
        for name in re.findall(r'\b(?:symbol|optionalSymbol)\s*\(\s*"([a-z0-9_]+)"', macos_bridge)
    )
    win_bridge = read_text(ROOT / "apps/windows/Bridge/KfrRdBridgeNative.cs")
    for fn in header_fns:
        if fn not in macos_bindings and fn not in PLATFORM_OPTIONAL_MACOS:
            warnings.append(f"[ABI_MACOS] C ABI '{fn}' not referenced in macOS Bridge")
        if fn not in win_bridge:
            warnings.append(f"[ABI_WIN] C ABI '{fn}' not referenced in Windows Bridge")


def check_rpc_closure() -> None:
    rpc_rs = strip_test_code(read_text(ROOT / "engine/kfr-rd-bridge/src/rpc.rs"))
    defined_rpcs = set(re.findall(r'"([a-z][a-z0-9_]+)"\s*=>', rpc_rs))
    if not defined_rpcs:
        errors.append("[RPC] Could not parse RPC methods from rpc.rs")
        return

    macos_src = "\n".join(
        read_text(p) for p in (ROOT / "apps/macos/Sources").rglob("*.swift")
    )
    win_src = "\n".join(read_text(p) for p in (ROOT / "apps/windows").rglob("*.cs"))

    called_swift = set(
        re.findall(r'\b(?:rpcCall|rpc)\(\s*"([a-z][a-z0-9_]+)"', macos_src)
    )
    called_cs = set(re.findall(r'\bCallRpc\w*\(\s*"([a-z][a-z0-9_]+)"', win_src))

    for method in sorted(called_swift - defined_rpcs):
        errors.append(f"[RPC_MACOS] Swift calls undefined RPC '{method}'")
    for method in sorted(called_cs - defined_rpcs):
        errors.append(f"[RPC_WIN] C# calls undefined RPC '{method}'")


def check_ui_blocking() -> None:
    for path in (ROOT / "apps/windows").rglob("*.cs"):
        for idx, line in enumerate(read_text(path).splitlines(), 1):
            stripped = line.strip()
            if stripped.startswith("//"):
                continue
            if re.search(r"\.GetAwaiter\(\)\.GetResult\(\)|\.Result\b", stripped):
                if "TaskCompletionSource" not in stripped and "Dialog" not in stripped:
                    warnings.append(
                        f"[UI_BLOCK_WIN] {path.relative_to(ROOT)}:{idx}: {stripped[:80]}"
                    )

    for path in (ROOT / "apps/macos/Sources").rglob("*.swift"):
        for idx, line in enumerate(read_text(path).splitlines(), 1):
            stripped = line.strip()
            if stripped.startswith("//"):
                continue
            if "Thread.sleep(" in stripped:
                errors.append(
                    f"[UI_BLOCK_MAC] {path.relative_to(ROOT)}:{idx}: Thread.sleep in Swift UI code"
                )


def check_secret_hygiene() -> None:
    scan_dirs = [
        "crates/kfr-server",
        "engine/kfr-rd-bridge/src",
        "apps/macos/Sources",
        "apps/windows",
        "deploy",
        ".github/workflows",
        "docs/governance",
    ]
    for rel_dir in scan_dirs:
        base = ROOT / rel_dir
        if not base.exists():
            continue
        for path in base.rglob("*"):
            if not path.is_file() or path.suffix in {".png", ".jpg", ".icns", ".car", ".exe"}:
                continue
            text = read_text(path)
            for needle in SECRET_NEEDLES:
                if needle in text:
                    errors.append(
                        f"[SECRET] Sensitive literal '{needle}' found in {path.relative_to(ROOT)}"
                    )


def main() -> int:
    check_file_sizes()
    check_anti_fake_wiring()
    check_c_abi_closure()
    check_rpc_closure()
    check_ui_blocking()
    check_secret_hygiene()

    if warnings:
        print(f"arch_guard: {len(warnings)} warning(s):")
        for item in warnings:
            print(f"  WARN  {item}")
    if errors:
        print(f"arch_guard: FAILED with {len(errors)} error(s):")
        for item in errors:
            print(f"  ERROR {item}")
        return 1
    print(f"arch_guard: OK (0 errors, {len(warnings)} warnings)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
