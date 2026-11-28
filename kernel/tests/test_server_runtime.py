"""Exercise common startup, arguments, gp initialization, and panic dispatch."""

import os
import re
import shutil
import subprocess
import threading

import pytest

from conftest import ROOT
from qemu_harness import QemuSession


@pytest.mark.qemu
@pytest.mark.parametrize("heap_size", [4096, 16384], ids=["small-heap", "larger-heap"])
def test_server_runtime(tmp_path, kernel_binary, rootfs_image, request, heap_size, server_target_dir):
    profile = request.config.getoption("--kernel-profile")
    target = "riscv32ima-unknown-none-elf"
    env = dict(os.environ)
    script = ROOT.parent / "serverlib/linker/server.ld"
    env["RUSTFLAGS"] = (
        f"-C link-arg=-T{script} -C link-arg=--defsym=SERVER_HEAP_SIZE={heap_size} "
        "-C link-arg=--no-relax"
    )
    image = tmp_path / "rootfs.ext4"
    shutil.copy2(rootfs_image, image)
    for name, features in [("runtime-test", []), ("runtime-custom", ["--features", "custom-panic"])]:
        target_dir = server_target_dir(target, profile, env["RUSTFLAGS"], features)
        subprocess.run([
            "cargo", "+nightly", "build", "--target", target, "-Z", "build-std=core,alloc",
            "--target-dir", str(target_dir), *features,
            *(["--release"] if profile == "release" else []),
        ], cwd=ROOT / "tests/user/server_runtime", env=env, check=True)
        binary = target_dir / target / profile / "server-runtime-test"
        installed = subprocess.run([
            "debugfs", "-w", "-R", f"write {binary} /{name}", str(image),
        ], capture_output=True, text=True, check=True)
        assert "Allocated inode:" in installed.stdout, installed.stdout + installed.stderr
    session = QemuSession(
        kernel=kernel_binary, image=image,
        qemu=os.environ.get("QEMU_SYSTEM_RISCV32", "qemu-system-riscv32"),
        boot_timeout=request.config.getoption("--qemu-boot-timeout"),
        command_timeout=request.config.getoption("--qemu-command-timeout"),
        boot_marker=os.environ.get("QEMU_BOOT_MARKER", "into the schedulervere"),
    )
    try:
        session.start()
        session.boot()
        assert session.run("/runtime-test async", timeout=15).status == 0
        assert session.run("/runtime-test async-exec", timeout=15).status == 0
        result = session.run("/runtime-test async-cross", timeout=15)
        assert result.status == 0, result.output
        assert "ASYNC_CROSS_OK" in result.output
        for value in ["268435456", "0x10000000", "0X10000000"]:
            result = session.run(f"/runtime-test {value}")
            assert result.status == 0, result.output
            assert "SERVER_RUNTIME_OK" in result.output
        for value in ["", "''", "0x", "oops", "4294967296", "0x100000000", "-1", "1 2"]:
            result = session.run(f"/runtime-test {value}")
            assert result.status == 2, result.output
        assert session.run("/runtime-test panic").status == 1
        assert session.run("/runtime-custom panic").status == 7
        assert session.run("/runtime-custom 268435456").status == 0
        result = session.run("/runtime-test heap")
        assert result.status == 0, result.output
        assert "SERVER_HEAP_OK" in result.output
        assert session.run("/runtime-test oom").status == 1
        assert session.run("/runtime-custom oom").status == 1
        assert session.run("/bin/true").status == 0
        # Last in this VM: a final in-flight Ctrl-C must not affect another
        # shell command. READY output alone does not prove receive has started.
        session._send("/runtime-test async-interrupt\n")
        session._wait_for_match(re.compile(rb"(?m)^ASYNC_WAIT\r?$"), 10)
        stop = threading.Event()

        def interrupt():
            for _ in range(50):
                if stop.is_set():
                    break
                session._send("\x03")
                if stop.wait(0.2):
                    break

        sender = threading.Thread(target=interrupt, daemon=True)
        sender.start()
        try:
            session._wait_for_match(re.compile(rb"(?m)^ASYNC_INTR_OK\r?$"), 15)
        finally:
            stop.set()
            sender.join()
    except Exception:
        session.close()
        session.save_artifacts(ROOT / "build/test-artifacts", "server-runtime")
        raise
    finally:
        session.close()
