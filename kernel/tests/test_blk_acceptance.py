"""Real executable acceptance; does not infer cache hits or persistence."""
import os
import shutil
import subprocess
from pathlib import Path

import pytest

from conftest import ROOT
from qemu_harness import QemuSession

pytestmark = pytest.mark.qemu


def test_large_file_concurrent_readers(tmp_path, kernel_binary, rootfs_image, request):
    payload = bytes((i * 37 + i // 512) & 255 for i in range(65536))
    source = tmp_path / "pattern"
    source.write_bytes(payload)
    image = tmp_path / "reads.ext4"
    shutil.copy2(rootfs_image, image)
    result = subprocess.run(["debugfs", "-w", "-R", f"write {source} /pattern", str(image)],
                            check=True, capture_output=True, text=True)
    assert "Allocated inode:" in result.stdout
    session = QemuSession(
        kernel=kernel_binary, image=image,
        boot_timeout=request.config.getoption("--qemu-boot-timeout"),
        command_timeout=60,
    )
    obj, probe = tmp_path / "readers.o", tmp_path / "readers"
    subprocess.run(["clang", "--target=riscv32-unknown-none-elf", "-march=rv32ima",
                    "-mabi=ilp32", "-ffreestanding", "-fno-builtin",
                    "-fno-stack-protector", "-msmall-data-limit=0", "-O1", "-c",
                    str(ROOT / "tests/user/blk_readers.c"), "-o", str(obj)], check=True)
    sysroot = subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip()
    host = next(line[6:] for line in subprocess.check_output(["rustc", "-vV"], text=True).splitlines()
                if line.startswith("host: "))
    linker = Path(sysroot) / "lib/rustlib" / host / "bin/rust-lld"
    subprocess.run([str(linker), "-flavor", "gnu", "-m", "elf32lriscv", "-Ttext=0x10000",
                    "--entry=_start", str(obj), "-o", str(probe)], check=True)
    installed = subprocess.run(["debugfs", "-w", "-R", f"write {probe} /readers", str(image)],
                               check=True, capture_output=True, text=True)
    assert "Allocated inode:" in installed.stdout
    try:
        session.start()
        session.boot()
        result = session.run("/readers")
        assert result.status == 0, result.output
        assert "BLK030_READERS_OK" in result.output
        assert session.run("sync; /bin/true").status == 0
    finally:
        session.close()


def test_external_debugger_observes_scheduled_init(tmp_path, rootfs_image):
    """Prove debugger feasibility without adding a kernel inspection syscall."""
    target = tmp_path / "target"
    env = dict(os.environ, CARGO_PROFILE_RELEASE_DEBUG="2")
    subprocess.run(["cargo", "build", "--release", "--target-dir", str(target)],
                   cwd=ROOT, env=env, check=True)
    binary = target / "riscv32ima-unknown-none-elf/release/main"
    image = tmp_path / "debug.ext4"
    shutil.copy2(rootfs_image, image)
    # Keep the UNIX socket short regardless of pytest's temporary-path length.
    import tempfile
    with tempfile.TemporaryDirectory(prefix="blk030-", dir="/tmp/opencode") as directory:
        socket = Path(directory) / "gdb"
        session = QemuSession(kernel=binary, image=image, gdb_socket=socket, start_paused=True)
        script = Path(directory) / "probe.gdb"
        script.write_text(
            "set pagination off\n"
            f"target remote {socket}\n"
            "break main::init_bootstrap\ncontinue\n"
            "set language c\n"
            "printf \"BLK030_CURRENT=%p\\n\", 'main::CPU'.current\n"
            "detach\nquit\n"
        )
        try:
            session.start()
            # Reader startup is not a socket-readiness guarantee; GDB retries
            # connection refusal using its bounded remote connection timeout.
            result = subprocess.run(
                ["gdb", "--batch", "-nx", str(binary),
                 "-ex", "set tcp auto-retry on", "-x", str(script)],
                capture_output=True, text=True, timeout=60, check=True,
            )
            assert "BLK030_CURRENT=0x" in result.stdout, result.stdout + result.stderr
            assert "BLK030_CURRENT=0x0\n" not in result.stdout
            session.boot()
            assert session.run('/bin/true').status == 0
        finally:
            session.close()
