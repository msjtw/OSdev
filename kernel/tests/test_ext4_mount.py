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
        env={**os.environ, "ROOTFS_PROFILE": "write-candidate"},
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
    ("candidate", "write profile eligible"),
    ("read-only-device", "write profile eligible"),
    ("legacy", "write profile ineligible"),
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
        mode = "read-only" if variant == "read-only-device" else "writable"
        assert f"ext4: block device {mode}" in session.transcript
        session._wait_for(b"/ #", 60)
        contents = session.run("cat /lorem.txt")
        assert contents.status == 0
        assert "Lorem ipsum" in contents.output
        denied = session.run("printf x >/ext4-002")
        assert denied.status != 0
        assert "Read-only file system" in denied.output
    finally:
        session.close()
