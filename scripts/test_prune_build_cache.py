from __future__ import annotations

import importlib.util
import json
import os
import pathlib
import sys
import tempfile
import time
import unittest

ROOT = pathlib.Path(__file__).resolve().parent.parent
SCRIPT_PATH = pathlib.Path(__file__).resolve().parent / "prune-build-cache.py"
SPEC = importlib.util.spec_from_file_location("prune_build_cache", SCRIPT_PATH)
assert SPEC is not None and SPEC.loader is not None
prune_mod = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = prune_mod
SPEC.loader.exec_module(prune_mod)


def make_file(path: pathlib.Path, size: int, mtime: float) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(b"x" * size)
    os.utime(path, (mtime, mtime))


def set_tree_mtime(path: pathlib.Path, mtime: float) -> None:
    for root, dirs, files in os.walk(path, topdown=False):
        for name in files:
            os.utime(os.path.join(root, name), (mtime, mtime))
        for name in dirs:
            os.utime(os.path.join(root, name), (mtime, mtime))
    os.utime(path, (mtime, mtime))


def make_modern_unit(
    crate_dir: pathlib.Path,
    hash_id: str,
    marker: str,
    out_files: list[str],
    mtime: float,
    has_run: bool = False,
    fp_meta: dict[str, object] | None = None,
) -> pathlib.Path:
    unit = crate_dir / hash_id
    if marker:
        make_file(unit / "fingerprint" / marker, 16, mtime)
        if fp_meta is not None:
            make_file(unit / "fingerprint" / f"{marker}.json", 0, mtime)
            (unit / "fingerprint" / f"{marker}.json").write_text(
                json.dumps(fp_meta), encoding="utf-8"
            )
    else:
        (unit / "fingerprint").mkdir(parents=True, exist_ok=True)
    for fname in out_files:
        make_file(unit / "out" / fname, 4096, mtime)
    if has_run:
        make_file(unit / "run" / "stdout", 64, mtime)
    set_tree_mtime(unit, mtime)
    return unit


class PruneBuildCacheTests(unittest.TestCase):
    def setUp(self) -> None:
        scratch = ROOT / ".scratch"
        scratch.mkdir(parents=True, exist_ok=True)
        self.tmp = tempfile.TemporaryDirectory(dir=scratch)
        self.base = pathlib.Path(self.tmp.name)

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def test_preserves_distinct_cargo_1100_roles_and_target_tmp(self) -> None:
        now = time.time()
        old_30d = now - 30 * 86400
        old_10d = now - 10 * 86400
        old_5d = now - 5 * 86400
        fresh_1h = now - 3600
        cutoff = now - 3 * 86400

        target = self.base / "target"
        dbg = target / "debug"

        # Cargo 1.100 单次构建的 4 类目录（构建脚本、执行、rmeta、rlib）即使 30 天未动也不得互相淘汰
        libc_dir = dbg / "build" / "libc"
        bs = make_modern_unit(
            libc_dir, "1111000000000001", "build-script-build-script-build", ["build_script_build"], old_30d
        )
        run = make_modern_unit(
            libc_dir, "1111000000000002", "run-build-script-build-script-build", [], old_30d, has_run=True
        )
        rmeta = make_modern_unit(
            libc_dir, "1111000000000003", "lib-libc", ["liblibc-1111000000000003.rmeta", "libc.d"], old_30d
        )
        rlib = make_modern_unit(
            libc_dir, "1111000000000004", "lib-libc", ["liblibc-1111000000000004.rlib", "libc.d"], old_30d
        )

        # 同类角色超过 keep=2 且早于 3 天会被清理；不完整编译残骸超过 3 天也会清理
        bridge_dir = dbg / "build" / "kfr-rd-bridge"
        make_modern_unit(bridge_dir, "aaaa000000000001", "lib-kfr_rd_bridge", ["lib.rlib"], old_10d)
        make_modern_unit(bridge_dir, "aaaa000000000002", "lib-kfr_rd_bridge", ["lib.rlib"], old_5d)
        make_modern_unit(bridge_dir, "aaaa000000000003", "lib-kfr_rd_bridge", ["lib.rlib"], fresh_1h)
        incomplete_old = make_modern_unit(bridge_dir, "aaaa000000000099", "", ["partial.o"], old_10d)
        incomplete_new = make_modern_unit(bridge_dir, "aaaa000000000098", "", ["partial.o"], fresh_1h)

        # Cargo 1.100 下已由新版取代且早于 3 天的旧版平铺目录应清理，未超期的旧版目录保留
        legacy_old = dbg / "build" / "kfr-rd-bridge-abcdef0123456789"
        make_file(legacy_old / "out" / "x", 4096, old_5d)
        set_tree_mtime(legacy_old, old_5d)

        # 3 天内的 3 组哈希全部保留；旧测试可执行文件超出 keep=2 且早于 3 天才清理
        for h, ts in [
            ("bbbb000000000001", now - 2 * 86400),
            ("bbbb000000000002", now - 1 * 86400),
            ("bbbb000000000003", fresh_1h),
        ]:
            make_file(dbg / "deps" / f"libkfr_rd_bridge-{h}.rlib", 4096, ts)
        for h, ts in [
            ("cccc000000000001", old_10d),
            ("cccc000000000002", old_5d),
            ("cccc000000000003", fresh_1h),
        ]:
            make_file(dbg / "deps" / f"kfr_rd_bridge-{h}", 4096, ts)

        # 增量缓存与 target/tmp 保护
        inc_kept = dbg / "incremental" / "kfr_rd_bridge-111aaabbb"
        make_file(inc_kept / "s-old-session" / "dep-graph.bin", 4096, old_10d)
        set_tree_mtime(inc_kept / "s-old-session", old_10d)
        make_file(inc_kept / "s-new-session" / "dep-graph.bin", 4096, fresh_1h)
        set_tree_mtime(inc_kept / "s-new-session", fresh_1h)
        os.utime(inc_kept, (fresh_1h, fresh_1h))

        dead_inc = dbg / "incremental" / "kfr_core-999zzz"
        make_file(dead_inc / "s-dead" / "dep-graph.bin", 4096, old_10d)
        set_tree_mtime(dead_inc, old_10d)

        make_file(target / "step3-cargo" / "registry" / "pkg", 4096, fresh_1h)
        cargo_tmp = target / "tmp" / "integration_run" / "socket"
        make_file(cargo_tmp, 128, old_30d)

        active = {"kfr_rd_bridge", "build_script_build"}

        dry = prune_mod.prune_cargo_target(
            target, active, keep=2, cutoff=cutoff, dry_run=True, verbose=False, cargo_version=(1, 100)
        )
        self.assertGreater(dry.removed, 0)
        self.assertEqual(dry.failed, 0)
        self.assertTrue(dead_inc.exists())

        res = prune_mod.prune_cargo_target(
            target, active, keep=2, cutoff=cutoff, dry_run=False, verbose=False, cargo_version=(1, 100)
        )
        self.assertEqual(res.failed, 0)
        self.assertTrue(bs.exists())
        self.assertTrue(run.exists())
        self.assertTrue(rmeta.exists())
        self.assertTrue(rlib.exists())
        self.assertFalse((bridge_dir / "aaaa000000000001").exists())
        self.assertTrue((bridge_dir / "aaaa000000000002").exists())
        self.assertTrue((bridge_dir / "aaaa000000000003").exists())
        self.assertFalse(incomplete_old.exists())
        self.assertTrue(incomplete_new.exists())
        self.assertFalse(legacy_old.exists())
        self.assertTrue((dbg / "deps" / "libkfr_rd_bridge-bbbb000000000001.rlib").exists())
        self.assertFalse((dbg / "deps" / "kfr_rd_bridge-cccc000000000001").exists())
        self.assertTrue((dbg / "deps" / "kfr_rd_bridge-cccc000000000002").exists())
        self.assertTrue((dbg / "deps" / "kfr_rd_bridge-cccc000000000003").exists())
        self.assertFalse((inc_kept / "s-old-session").exists())
        self.assertTrue((inc_kept / "s-new-session").exists())
        self.assertFalse(dead_inc.exists())
        self.assertFalse((target / "step3-cargo").exists())
        self.assertTrue(cargo_tmp.exists())

    def test_preserves_cargo_188_legacy_build_dirs(self) -> None:
        now = time.time()
        old_30d = now - 30 * 86400
        old_10d = now - 10 * 86400
        old_5d = now - 5 * 86400
        cutoff = now - 3 * 86400
        target = self.base / "target188"
        build = target / "debug" / "build"

        make_modern_unit(build / "openssl-sys", "9999000000000001", "lib-openssl_sys", ["lib.rlib"], old_30d)
        legacy_bs = build / "openssl-sys-0000000000000001"
        make_file(legacy_bs / "build_script_build", 4096, old_30d)
        set_tree_mtime(legacy_bs, old_30d)
        legacy_run_old = build / "openssl-sys-0000000000000002"
        make_file(legacy_run_old / "output", 64, old_10d)
        set_tree_mtime(legacy_run_old, old_10d)
        legacy_run_mid = build / "openssl-sys-0000000000000003"
        make_file(legacy_run_mid / "output", 64, old_5d)
        set_tree_mtime(legacy_run_mid, old_5d)
        legacy_run_new = build / "openssl-sys-0000000000000004"
        make_file(legacy_run_new / "output", 64, now - 3600)
        set_tree_mtime(legacy_run_new, now - 3600)

        prune_mod.prune_cargo_target(
            target, None, keep=2, cutoff=cutoff, dry_run=False, verbose=False, cargo_version=(1, 88)
        )
        self.assertTrue(legacy_bs.exists())
        self.assertFalse(legacy_run_old.exists())
        self.assertTrue(legacy_run_mid.exists())
        self.assertTrue(legacy_run_new.exists())

    def test_prunes_swift_64_and_legacy_caches(self) -> None:
        now = time.time()
        cutoff = now - 3 * 86400
        swift_build = self.base / "apps/macos/.build"

        for container in (swift_build / "ModuleCache", swift_build / "out" / "ModuleCache.noindex"):
            for tag, ts in [
                ("AAAAAAAAAAAA", now - 10 * 86400),
                ("BBBBBBBBBBBB", now - 5 * 86400),
                ("CCCCCCCCCCCC", now - 3600),
            ]:
                d = container / tag
                make_file(d / "mod.pcm", 4096, ts)
                set_tree_mtime(d, ts)

        pcm_dir = swift_build / "out" / "SDKExplicitPrecompiledModules"
        make_file(pcm_dir / "modules.timestamp", 0, now - 20 * 86400)
        for tag, ts in [
            ("OLD111111111", now - 10 * 86400),
            ("MID222222222", now - 5 * 86400),
            ("NEW333333333", now - 3600),
        ]:
            make_file(pcm_dir / f"AppKit-{tag}.pcm", 4096, ts)

        make_file(swift_build / "stale.textClipping", 512, now)

        prune_mod.prune_swift_cache(swift_build, keep=2, cutoff=cutoff, dry_run=False, verbose=False)
        for container in (swift_build / "ModuleCache", swift_build / "out" / "ModuleCache.noindex"):
            self.assertFalse((container / "AAAAAAAAAAAA").exists())
            self.assertTrue((container / "BBBBBBBBBBBB").exists())
            self.assertTrue((container / "CCCCCCCCCCCC").exists())
        self.assertFalse((pcm_dir / "AppKit-OLD111111111.pcm").exists())
        self.assertTrue((pcm_dir / "AppKit-MID222222222.pcm").exists())
        self.assertTrue((pcm_dir / "AppKit-NEW333333333.pcm").exists())
        self.assertTrue((pcm_dir / "modules.timestamp").exists())
        self.assertFalse((swift_build / "stale.textClipping").exists())

    def test_windows_stat_fallback_and_failed_removal_accounting(self) -> None:
        class FakeWindowsStat:
            st_size = 1234

        self.assertEqual(prune_mod.stat_bytes(FakeWindowsStat()), (1234, True))  # type: ignore[arg-type]

        if os.geteuid() != 0:
            locked = self.base / "locked"
            victim = locked / "victim.bin"
            make_file(victim, 256, time.time())
            os.chmod(locked, 0o555)
            try:
                ok, freed = prune_mod.remove_path(victim, 256, dry_run=False, verbose=False, reason="test")
                stats = prune_mod.PruneStats()
                stats.record(ok, freed)
                self.assertFalse(ok)
                self.assertEqual(stats.removed, 0)
                self.assertEqual(stats.failed, 1)
                self.assertEqual(stats.freed, 0)
            finally:
                os.chmod(locked, 0o755)

    def test_preserves_parallel_workspace_variants_in_shared_target(self) -> None:
        now = time.time()
        old_30d = now - 30 * 86400
        old_10d = now - 10 * 86400
        old_5d = now - 5 * 86400
        fresh_1h = now - 3600
        cutoff = now - 3 * 86400
        target = self.base / "shared_target"
        sock_dir = target / "debug" / "build" / "socket2"

        # 合并 target/ 后多个工作区同时依赖不同版本/特性/profile，超期也不得相互挤出
        v_root = make_modern_unit(
            sock_dir, "1000000000000001", "lib-socket2", ["libsocket2.rlib"], old_30d,
            fp_meta={"target": 227, "path": 111, "features": '["all"]', "profile": 10},
        )
        v_bridge = make_modern_unit(
            sock_dir, "1000000000000002", "lib-socket2", ["libsocket2.rlib"], old_30d,
            fp_meta={"target": 227, "path": 222, "features": '["all"]', "profile": 20},
        )
        v_old_ver = make_modern_unit(
            sock_dir, "1000000000000003", "lib-socket2", ["libsocket2.rlib"], old_30d,
            fp_meta={"target": 629, "path": 333, "features": '["reuseport"]', "profile": 20},
        )
        # 同一变体超出 keep=2 且早于 3 天的旧哈希仍正常修剪
        same_meta = {"target": 227, "path": 444, "features": '["all"]', "profile": 20}
        dup_old = make_modern_unit(
            sock_dir, "2000000000000001", "lib-socket2", ["libsocket2.rlib"], old_10d, fp_meta=same_meta
        )
        dup_mid = make_modern_unit(
            sock_dir, "2000000000000002", "lib-socket2", ["libsocket2.rlib"], old_5d, fp_meta=same_meta
        )
        dup_new = make_modern_unit(
            sock_dir, "2000000000000003", "lib-socket2", ["libsocket2.rlib"], fresh_1h, fp_meta=same_meta
        )

        res = prune_mod.prune_cargo_target(
            target, None, keep=2, cutoff=cutoff, dry_run=False, verbose=False, cargo_version=(1, 100)
        )
        self.assertEqual(res.failed, 0)
        self.assertTrue(v_root.exists())
        self.assertTrue(v_bridge.exists())
        self.assertTrue(v_old_ver.exists())
        self.assertFalse(dup_old.exists())
        self.assertTrue(dup_mid.exists())
        self.assertTrue(dup_new.exists())
