import os
import shutil
import subprocess

import pytest

from conftest import ROOT
from qemu_harness import QemuSession

pytestmark = pytest.mark.qemu


@pytest.fixture(scope="module")
def candidate(tmp_path_factory):
    image = tmp_path_factory.mktemp("ext4-candidate") / "root.ext4"
    subprocess.run(
        [ROOT / "mkrootfs.sh", image],
        check=True,
    )
    header = subprocess.check_output(
        ["dumpe2fs", "-h", image], text=True, env={**os.environ, "LC_ALL": "C"}
    )
    fields = dict(line.split(":", 1) for line in header.splitlines() if ":" in line)
    assert set(fields["Filesystem features"].split()) == {
        "extent", "filetype", "sparse_super", "large_file", "64bit",
    }
    assert fields["Block size"].strip() == "4096"
    assert fields["Inode size"].strip() == "256"
    return image


@pytest.mark.parametrize(("variant", "expected"), [
    ("candidate", "ext4: mounted root read-write"),
    ("read-only-device", "ext4: mounted root read-only"),
    ("legacy", "unsupported ext4 root image"),
])
def test_ext4_mount(candidate, tmp_path, kernel_binary, variant, expected):
    image = tmp_path / "root.ext4"
    shutil.copyfile(candidate, image)
    if variant == "legacy":
        subprocess.run(["tune2fs", "-j", image], check=True)
    session = QemuSession(
        kernel=kernel_binary, image=image,
        qemu=os.environ.get("QEMU_SYSTEM_RISCV32", "qemu-system-riscv32"),
        boot_timeout=60, command_timeout=20,
        read_only=variant == "read-only-device",
    )
    try:
        session.start()
        session._wait_for(expected.encode(), 60)
        if variant == "legacy":
            assert session.process.wait(timeout=10) == 0
            return
        mode = "read-only" if variant == "read-only-device" else "writable"
        assert f"ext4: block device {mode}" in session.transcript
        session._wait_for(b"/ #", 60)
        contents = session.run("cat /lorem.txt")
        assert contents.status == 0
        assert "Lorem ipsum" in contents.output
        mounts = session.run("cat /proc/mounts")
        if variant == "candidate":
            assert "rootfs / ext4 rw" in mounts.output
            writes = session.run("printf first >/new && printf second >>/new && cp /new /copy")
            assert writes.status == 0, writes.output
            copied = session.run("cat /copy")
            assert copied.status == 0 and "firstsecond" in copied.output
        else:
            assert "rootfs / ext4 ro" in mounts.output
            denied = session.run("printf x >/ext4-002")
            assert denied.status != 0
            assert "Read-only file system" in denied.output
    finally:
        session.close()


def test_writable_syscalls(candidate, kernel_binary, tmp_path):
    from ext4_fixture import free_blocks, install

    binary = tmp_path / "ext4-write"
    obj = tmp_path / "ext4-write.o"
    subprocess.run([
        "clang", "--target=riscv32-unknown-none-elf", "-march=rv32ima", "-mabi=ilp32",
        "-ffreestanding", "-fno-builtin", "-fno-stack-protector", "-msmall-data-limit=0",
        "-O1", "-c", ROOT / "tests/user/ext4_write.c", "-o", obj,
    ], check=True)
    from pathlib import Path
    sysroot = Path(subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip())
    host = next(line[6:] for line in subprocess.check_output(["rustc", "-vV"], text=True).splitlines()
                if line.startswith("host: "))
    subprocess.run([sysroot / "lib/rustlib" / host / "bin/rust-lld", "-flavor", "gnu",
                    "-m", "elf32lriscv", "-Ttext=0x10000", "--entry=_start", obj, "-o", binary], check=True)
    image = tmp_path / "syscalls.ext4"
    shutil.copyfile(candidate, image)
    install(image, tmp_path, "writable-probe", binary.read_bytes())
    install(image, tmp_path, "padding", b"P" * ((free_blocks(image) - 48) * 4096))
    session = QemuSession(kernel=kernel_binary, image=image, boot_timeout=60, command_timeout=90,
                          qemu=os.environ.get("QEMU_SYSTEM_RISCV32", "qemu-system-riscv32"))
    try:
        session.start()
        session._wait_for(b"/ #", 60)
        result = session.run("/writable-probe")
        assert result.status == 0, f"failed at ext4_write.c:{result.status}\n{result.output}"
    finally:
        session.close()
