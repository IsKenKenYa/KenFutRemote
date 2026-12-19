from __future__ import annotations

import argparse
from dataclasses import dataclass
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import time

ROOT = pathlib.Path(__file__).resolve().parent.parent
HASH16_RE = re.compile(r"^(.+)-([0-9a-f]{16})$")
DEPS_HASH_RE = re.compile(r"^([A-Za-z0-9_]+)-([0-9a-f]{16})(?:\.(.+))?$")
INC_DIR_RE = re.compile(r"^([A-Za-z0-9_]+)-([0-9a-zA-Z]+)$")
SWIFT_HASH_DIR_RE = re.compile(r"^[0-9A-Za-z]{10,}$")
SWIFT_PCM_RE = re.compile(r"^(.+)-([0-9A-Za-z]{10,})\.pcm$")
LOCK_NAME_RE = re.compile(r'^name = "([^"]+)"$', re.MULTILINE)
BUILD_SCRIPT_CRATES = {"build_script_build", "build_script_main"}
AD_HOC_SUBDIRS = ("step3-cargo", "cargo-home", "brew-cache")


@dataclass
class PruneStats:
    removed: int = 0
    failed: int = 0
    freed: int = 0
    estimated: bool = False

    def record(self, ok: bool, size: int) -> None:
        if ok:
            self.removed += 1
            self.freed += size
        else:
            self.failed += 1

    def merge(self, other: PruneStats) -> None:
        self.removed += other.removed
        self.failed += other.failed
        self.freed += other.freed
        if other.estimated:
            self.estimated = True


def norm(name: str) -> str:
    return name.replace("-", "_")


def stat_bytes(st: os.stat_result) -> tuple[int, bool]:
    blocks = getattr(st, "st_blocks", None)
    if blocks is not None:
        return blocks * 512, False
    return st.st_size, True


def dir_stats(path: pathlib.Path) -> tuple[int, float, bool]:
    seen: set[tuple[int, int]] = set()
    total_bytes = 0
    estimated = False
    try:
        st_root = path.lstat()
        latest_mtime = st_root.st_mtime
    except OSError:
        return 0, 0.0, False
    if not path.is_dir() or path.is_symlink():
        b, est = stat_bytes(st_root)
        return b, latest_mtime, est
    stack = [path]
    while stack:
        cur = stack.pop()
        try:
            with os.scandir(cur) as it:
                for entry in it:
                    try:
                        st = entry.stat(follow_symlinks=False)
                    except OSError:
                        continue
                    if st.st_mtime > latest_mtime:
                        latest_mtime = st.st_mtime
                    if entry.is_dir(follow_symlinks=False):
                        stack.append(pathlib.Path(entry.path))
                    else:
                        key = (st.st_dev, st.st_ino)
                        if key not in seen:
                            seen.add(key)
                            b, est = stat_bytes(st)
                            total_bytes += b
                            estimated = estimated or est
        except OSError:
            continue
    return total_bytes, latest_mtime, estimated


def file_bytes_and_mtime(path: pathlib.Path) -> tuple[int, float, bool]:
    try:
        st = path.lstat()
        b, est = stat_bytes(st)
        return b, st.st_mtime, est
    except OSError:
        return 0, 0.0, False


def fmt_size(num_bytes: int) -> str:
    if num_bytes >= 1024 ** 3:
        return f"{num_bytes / (1024 ** 3):.2f} GiB"
    if num_bytes >= 1024 ** 2:
        return f"{num_bytes / (1024 ** 2):.1f} MiB"
    if num_bytes >= 1024:
        return f"{num_bytes / 1024:.1f} KiB"
    return f"{num_bytes} B"


def detect_cargo_version() -> tuple[int, int] | None:
    try:
        out = subprocess.check_output(
            ["cargo", "--version"], cwd=ROOT, stderr=subprocess.DEVNULL, text=True
        )
    except (OSError, subprocess.SubprocessError):
        return None
    m = re.search(r"\bcargo\s+(\d+)\.(\d+)", out)
    if not m:
        return None
    return int(m.group(1)), int(m.group(2))


def collect_active_crates(
    manifests: list[pathlib.Path], lockfiles: list[pathlib.Path]
) -> set[str] | None:
    active: set[str] = set(BUILD_SCRIPT_CRATES)
    for manifest in manifests:
        if not manifest.exists():
            continue
        try:
            out = subprocess.check_output(
                [
                    "cargo",
                    "metadata",
                    "--no-deps",
                    "--locked",
                    "--format-version",
                    "1",
                    "--manifest-path",
                    str(manifest),
                ],
                cwd=ROOT,
                stderr=subprocess.DEVNULL,
                text=True,
            )
            data = json.loads(out)
        except (OSError, subprocess.SubprocessError, json.JSONDecodeError):
            return None
        for pkg in data.get("packages", []):
            active.add(norm(pkg["name"]))
            for target in pkg.get("targets", []):
                active.add(norm(target["name"]))
    for lock in lockfiles:
        if not lock.exists():
            continue
        text = lock.read_text(encoding="utf-8", errors="ignore")
        for match in LOCK_NAME_RE.finditer(text):
            active.add(norm(match.group(1)))
    return active


def remove_path(
    path: pathlib.Path, size_bytes: int, dry_run: bool, verbose: bool, reason: str
) -> tuple[bool, int]:
    if verbose or dry_run:
        tag = "DRY-RUN" if dry_run else "REMOVE"
        rel = path.relative_to(ROOT) if path.is_relative_to(ROOT) else path
        print(f"  [{tag}] {fmt_size(size_bytes):>10s}  {rel} ({reason})")
    if dry_run:
        return True, size_bytes
    try:
        if path.is_dir() and not path.is_symlink():
            shutil.rmtree(path)
        else:
            path.unlink()
        return True, size_bytes
    except OSError as err:
        print(f"  [WARN] 删除失败 {path}: {err}", file=sys.stderr)
        return False, 0


def modern_build_role(unit_dir: pathlib.Path) -> tuple[str, bool]:
    # 区分同一次构建的构建脚本、执行输出、rmeta 校验与完整编译产物，避免相互淘汰
    fp_dir = unit_dir / "fingerprint"
    markers: list[str] = []
    if fp_dir.is_dir():
        try:
            for item in fp_dir.iterdir():
                name = item.name
                if (
                    name.startswith(".")
                    or name.endswith(".json")
                    or name == "invoked.timestamp"
                    or name.startswith(("dep-", "output-"))
                ):
                    continue
                markers.append(name)
        except OSError:
            pass
    if not markers:
        return "incomplete", False
    marker = sorted(markers)[0]
    fp_meta = ""
    fp_json = fp_dir / f"{marker}.json"
    if fp_json.is_file():
        try:
            meta = json.loads(fp_json.read_text(encoding="utf-8", errors="ignore"))
            if isinstance(meta, dict):
                # 合并多工作区 target/ 时按版本路径、特性、目标与 profile 区分并行活跃变体
                fp_meta = (
                    f"|t={meta.get('target')}|p={meta.get('path')}"
                    f"|f={meta.get('features')}|pr={meta.get('profile')}"
                )
        except (OSError, json.JSONDecodeError):
            pass
    if marker.startswith("run-build-script-") or (unit_dir / "run").is_dir():
        return f"run:{marker}{fp_meta}", True
    out_dir = unit_dir / "out"
    if out_dir.is_dir():
        try:
            out_names = [e.name for e in out_dir.iterdir() if not e.name.startswith(".")]
        except OSError:
            out_names = []
        has_rmeta = any(n.endswith(".rmeta") for n in out_names)
        if has_rmeta and all(n.endswith((".rmeta", ".d")) for n in out_names):
            return f"{marker}:rmeta{fp_meta}", True
    return f"{marker}:artifact{fp_meta}", True


def legacy_build_role(entry: pathlib.Path) -> str:
    if (
        (entry / "output").is_file()
        or (entry / "root-output").is_file()
        or (entry / "invoked.timestamp").is_file()
    ):
        return "run"
    return "build-script"


def prune_build_dir(
    build_dir: pathlib.Path,
    keep: int,
    cutoff: float,
    cargo_version: tuple[int, int] | None,
    dry_run: bool,
    verbose: bool,
) -> PruneStats:
    stats = PruneStats()
    if not build_dir.is_dir():
        return stats

    legacy_entries: list[tuple[str, pathlib.Path]] = []
    modern_dirs: list[pathlib.Path] = []
    modern_crates: set[str] = set()
    for entry in sorted(build_dir.iterdir()):
        if not entry.is_dir() or entry.is_symlink():
            continue
        legacy = HASH16_RE.match(entry.name)
        if legacy:
            legacy_entries.append((legacy.group(1), entry))
            continue
        modern_dirs.append(entry)
        if any(sub.is_dir() and not sub.is_symlink() for sub in entry.iterdir()):
            modern_crates.add(entry.name)

    modern_active = cargo_version is not None and cargo_version >= (1, 100)
    legacy_groups: dict[tuple[str, str], list[tuple[float, int, pathlib.Path]]] = {}
    for crate_name, entry in legacy_entries:
        size, mtime, est = dir_stats(entry)
        stats.estimated = stats.estimated or est
        if modern_active and crate_name in modern_crates:
            if mtime < cutoff:
                ok, f = remove_path(entry, size, dry_run, verbose, "旧版 build 布局")
                stats.record(ok, f)
            continue
        role = legacy_build_role(entry)
        legacy_groups.setdefault((crate_name, role), []).append((mtime, size, entry))

    for (_crate, _role), items in sorted(legacy_groups.items()):
        items.sort(key=lambda item: item[0], reverse=True)
        for mtime, size, entry in items[keep:]:
            if mtime < cutoff:
                ok, f = remove_path(entry, size, dry_run, verbose, "过期旧版 build 哈希")
                stats.record(ok, f)

    # Cargo 1.100+ 布局为 build/<crate>/<hash>/
    for crate_dir in modern_dirs:
        by_role: dict[tuple[str, bool], list[tuple[float, int, pathlib.Path]]] = {}
        for sub in crate_dir.iterdir():
            if not sub.is_dir() or sub.is_symlink():
                continue
            role, enforce_keep = modern_build_role(sub)
            size, mtime, est = dir_stats(sub)
            stats.estimated = stats.estimated or est
            by_role.setdefault((role, enforce_keep), []).append((mtime, size, sub))
        for (_role, enforce_keep), hashes in sorted(by_role.items()):
            hashes.sort(key=lambda item: item[0], reverse=True)
            limit = keep if enforce_keep else 0
            reason = "过期 build 哈希" if enforce_keep else "不完整 build 目录"
            for mtime, size, sub in hashes[limit:]:
                if mtime < cutoff:
                    ok, f = remove_path(sub, size, dry_run, verbose, reason)
                    stats.record(ok, f)
    return stats


def prune_incremental_dir(
    inc_dir: pathlib.Path,
    active_crates: set[str] | None,
    keep: int,
    cutoff: float,
    dry_run: bool,
    verbose: bool,
) -> PruneStats:
    stats = PruneStats()
    if not inc_dir.is_dir():
        return stats
    by_crate: dict[str, list[tuple[float, int, pathlib.Path]]] = {}
    for entry in inc_dir.iterdir():
        if not entry.is_dir() or entry.is_symlink():
            continue
        m = INC_DIR_RE.match(entry.name)
        if not m:
            continue
        crate_ident = m.group(1)
        size, mtime, est = dir_stats(entry)
        stats.estimated = stats.estimated or est
        by_crate.setdefault(crate_ident, []).append((mtime, size, entry))

    for crate_ident, items in sorted(by_crate.items()):
        items.sort(key=lambda item: item[0], reverse=True)
        newest_mtime = items[0][0]
        is_dead = (
            active_crates is not None
            and crate_ident not in active_crates
            and newest_mtime < cutoff
        )
        for idx, (mtime, size, entry) in enumerate(items):
            if is_dead or (idx >= keep and mtime < cutoff):
                reason = "已移出工作区的增量缓存" if is_dead else "过期增量哈希"
                ok, f = remove_path(entry, size, dry_run, verbose, reason)
                stats.record(ok, f)
                continue
            # 保留的增量哈希目录下仅留最近 1 个会话快照 s-*
            sessions: list[tuple[float, int, pathlib.Path]] = []
            for sub in entry.iterdir():
                if sub.is_dir() and sub.name.startswith("s-"):
                    s_size, s_mtime, s_est = dir_stats(sub)
                    stats.estimated = stats.estimated or s_est
                    sessions.append((s_mtime, s_size, sub))
            sessions.sort(key=lambda item: item[0], reverse=True)
            for s_mtime, s_size, sub in sessions[1:]:
                if s_mtime < cutoff:
                    ok, f = remove_path(sub, s_size, dry_run, verbose, "旧增量会话快照")
                    stats.record(ok, f)
    return stats


def prune_deps_dir(
    deps_dir: pathlib.Path,
    keep: int,
    cutoff: float,
    dry_run: bool,
    verbose: bool,
) -> PruneStats:
    stats = PruneStats()
    if not deps_dir.is_dir():
        return stats
    # 按 (crate 标识, 产物类别, hash16) 分组，分别保留最近 keep 组
    groups: dict[tuple[str, str], dict[str, list[tuple[float, int, pathlib.Path]]]] = {}
    for entry in deps_dir.iterdir():
        if not entry.is_file() or entry.is_symlink():
            continue
        m = DEPS_HASH_RE.match(entry.name)
        if not m:
            continue
        crate_ident, hash16, ext = m.group(1), m.group(2), m.group(3) or ""
        kind = "exe" if ext == "" else "lib"
        size, mtime, est = file_bytes_and_mtime(entry)
        stats.estimated = stats.estimated or est
        groups.setdefault((crate_ident, kind), {}).setdefault(hash16, []).append(
            (mtime, size, entry)
        )

    for (_crate_ident, _kind), by_hash in sorted(groups.items()):
        ranked: list[tuple[float, int, str, list[tuple[float, int, pathlib.Path]]]] = []
        for hash16, files in by_hash.items():
            max_mtime = max(f[0] for f in files)
            tot_size = sum(f[1] for f in files)
            ranked.append((max_mtime, tot_size, hash16, files))
        ranked.sort(key=lambda item: item[0], reverse=True)
        for idx, (max_mtime, _tot_size, _hash16, files) in enumerate(ranked):
            if idx < keep or max_mtime >= cutoff:
                continue
            for _fm, fsize, fpath in files:
                ok, f = remove_path(fpath, fsize, dry_run, verbose, "过期依赖哈希")
                stats.record(ok, f)
    return stats


def prune_cargo_target(
    target_dir: pathlib.Path,
    active_crates: set[str] | None,
    keep: int,
    cutoff: float,
    dry_run: bool,
    verbose: bool,
    cargo_version: tuple[int, int] | None = (1, 100),
) -> PruneStats:
    stats = PruneStats()
    if not target_dir.is_dir():
        return stats
    for name in AD_HOC_SUBDIRS:
        ad_hoc = target_dir / name
        if ad_hoc.exists():
            size, _, est = dir_stats(ad_hoc)
            stats.estimated = stats.estimated or est
            ok, f = remove_path(ad_hoc, size, dry_run, verbose, "临时辅助缓存目录")
            stats.record(ok, f)
    for entry in target_dir.iterdir():
        if entry.is_dir() and entry.name.startswith("review-swift-"):
            size, mtime, est = dir_stats(entry)
            stats.estimated = stats.estimated or est
            if mtime < cutoff:
                ok, f = remove_path(entry, size, dry_run, verbose, "临时审查目录")
                stats.record(ok, f)
    for profile in ("debug", "release"):
        pdir = target_dir / profile
        if not pdir.is_dir():
            continue
        stats.merge(prune_build_dir(pdir / "build", keep, cutoff, cargo_version, dry_run, verbose))
        stats.merge(
            prune_incremental_dir(
                pdir / "incremental", active_crates, keep, cutoff, dry_run, verbose
            )
        )
        stats.merge(prune_deps_dir(pdir / "deps", keep, cutoff, dry_run, verbose))
    return stats


def prune_swift_cache(
    build_dir: pathlib.Path, keep: int, cutoff: float, dry_run: bool, verbose: bool
) -> PruneStats:
    stats = PruneStats()
    if not build_dir.is_dir():
        return stats
    for module_cache in (build_dir / "ModuleCache", build_dir / "out" / "ModuleCache.noindex"):
        if not module_cache.is_dir():
            continue
        hash_dirs: list[tuple[float, int, pathlib.Path]] = []
        for entry in module_cache.iterdir():
            if entry.is_dir() and SWIFT_HASH_DIR_RE.match(entry.name):
                size, mtime, est = dir_stats(entry)
                stats.estimated = stats.estimated or est
                hash_dirs.append((mtime, size, entry))
        hash_dirs.sort(key=lambda item: item[0], reverse=True)
        for mtime, size, entry in hash_dirs[keep:]:
            if mtime < cutoff:
                ok, f = remove_path(entry, size, dry_run, verbose, "过期 Swift ModuleCache")
                stats.record(ok, f)

    sdk_pcm_dir = build_dir / "out" / "SDKExplicitPrecompiledModules"
    if sdk_pcm_dir.is_dir():
        by_module: dict[str, list[tuple[float, int, pathlib.Path]]] = {}
        for entry in sdk_pcm_dir.iterdir():
            if not entry.is_file() or entry.is_symlink():
                continue
            m = SWIFT_PCM_RE.match(entry.name)
            if not m:
                continue
            size, mtime, est = file_bytes_and_mtime(entry)
            stats.estimated = stats.estimated or est
            by_module.setdefault(m.group(1), []).append((mtime, size, entry))
        for _mod, items in sorted(by_module.items()):
            items.sort(key=lambda item: item[0], reverse=True)
            for mtime, size, entry in items[keep:]:
                if mtime < cutoff:
                    ok, f = remove_path(entry, size, dry_run, verbose, "过期 Swift PCM 缓存")
                    stats.record(ok, f)

    for entry in build_dir.iterdir():
        if entry.is_file() and entry.suffix == ".textClipping":
            size, _, est = file_bytes_and_mtime(entry)
            stats.estimated = stats.estimated or est
            ok, f = remove_path(entry, size, dry_run, verbose, "误粘贴残留文件")
            stats.record(ok, f)
    return stats


def main() -> int:
    parser = argparse.ArgumentParser(
        description="按天龄修剪过期 Cargo/Swift 构建哈希，同时保留热缓存以避免重复擦写固态盘"
    )
    parser.add_argument(
        "--days",
        type=float,
        default=3.0,
        help="仅清理早于该天数的过期哈希或旧会话（默认 3.0，设为 0 可立即清掉非最新哈希）",
    )
    parser.add_argument(
        "--keep",
        type=int,
        default=2,
        help="每个 crate 至少永久保留的最新哈希变体数量（默认 2）",
    )
    parser.add_argument("--dry-run", action="store_true", help="仅预览待清理项与可释放空间")
    parser.add_argument("--verbose", action="store_true", help="打印每条清理明细")
    args = parser.parse_args()

    cutoff = time.time() - max(args.days, 0.0) * 86400.0
    keep = max(args.keep, 1)
    cargo_version = detect_cargo_version()

    root_active = collect_active_crates([ROOT / "Cargo.toml"], [ROOT / "Cargo.lock"])
    engine_active = collect_active_crates(
        [
            ROOT / "engine/kfr-rd-bridge/Cargo.toml",
            ROOT / "engine/kfr-moonlight/Cargo.toml",
            ROOT / "engine/rustdesk/Cargo.toml",
        ],
        [
            ROOT / "engine/kfr-rd-bridge/Cargo.lock",
            ROOT / "engine/kfr-moonlight/Cargo.lock",
            ROOT / "engine/rustdesk/Cargo.lock",
        ],
    )

    combined_active = (
        (root_active | engine_active)
        if (root_active is not None and engine_active is not None)
        else None
    )
    total = PruneStats()
    targets = [
        (ROOT / "target", combined_active),
        (ROOT / "engine/kfr-rd-bridge/target", engine_active),
        (ROOT / "crates/kfr-server/target", root_active),
        (ROOT / "engine/rustdesk/target", engine_active),
        (ROOT / "engine/kfr-moonlight/target", engine_active),
    ]
    for target_dir, active in targets:
        if not target_dir.is_dir():
            continue
        total.merge(
            prune_cargo_target(
                target_dir, active, keep, cutoff, args.dry_run, args.verbose, cargo_version
            )
        )

    total.merge(
        prune_swift_cache(ROOT / "apps/macos/.build", keep, cutoff, args.dry_run, args.verbose)
    )

    mode = "预览" if args.dry_run else "已清理"
    est_note = " (按逻辑大小估算)" if total.estimated else ""
    fail_note = f", 失败 {total.failed} 项" if total.failed else ""
    print(
        f"prune-build-cache ({mode}): {total.removed} 项, 释放 {fmt_size(total.freed)}{est_note}{fail_note}"
    )
    return 1 if total.failed else 0


if __name__ == "__main__":
    sys.exit(main())
