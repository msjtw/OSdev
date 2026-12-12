"""Durability through explicit sync and the independent shutdown barrier."""

import hashlib
import os
import re
import shutil
import subprocess
from pathlib import Path

import pytest

from conftest import ROOT
from qemu_harness import QemuSession
from ext4_fixture import install

pytestmark = pytest.mark.qemu
PAYLOAD = b'A' * (96 * 1024) + b'final'


@pytest.fixture(scope="module")
def base(tmp_path_factory):
    work = tmp_path_factory.mktemp("durability")
    image = work / "base.ext4"
    subprocess.run([ROOT / "mkrootfs.sh", image], check=True)
    obj = work / "helper.o"
    binary = work / "helper"
    subprocess.run([
        "clang", "--target=riscv32-unknown-none-elf", "-march=rv32ima", "-mabi=ilp32",
        "-ffreestanding", "-fno-builtin", "-fno-stack-protector", "-msmall-data-limit=0",
        "-O1", "-c", ROOT / "tests/user/ext4_durability.c", "-o", obj,
    ], check=True)
    sysroot = Path(subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip())
    host = next(line[6:] for line in subprocess.check_output(["rustc", "-vV"], text=True).splitlines()
                if line.startswith("host: "))
    subprocess.run([sysroot / "lib/rustlib" / host / "bin/rust-lld", "-flavor", "gnu",
                    "-m", "elf32lriscv", "-Ttext=0x10000", "--entry=_start", obj, "-o", binary], check=True)
    install(image, work, "durability-helper", binary.read_bytes())
    install(image, work, "source", PAYLOAD[:-5])
    install(image, work, "sentinel", b"unchanged")
    return image


def boot(guest):
    guest.start()
    guest._wait_for(b"/ #", 60)


def metadata(guest):
    result = guest.run("/durability-helper metadata")
    assert result.status == 0, result.output
    return re.search(r"(?m)^([a-f0-9]{208})\r?$", result.output)[1]


def session(kernel, image, **options):
    return QemuSession(kernel=kernel, image=image, command_timeout=60,
                       qemu=os.environ.get("QEMU_SYSTEM_RISCV32", "qemu-system-riscv32"), **options)


@pytest.mark.parametrize("boundary", ["sync", "poweroff"])
def test_ext4_durability(base, kernel_binary, tmp_path, boundary):
    image = tmp_path / "root.ext4"
    shutil.copyfile(base, image)
    guest = session(kernel_binary, image)
    rebooted = session(kernel_binary, image, read_only=True)
    try:
        boot(guest)
        result = guest.run("printf old >/durable && cat /source >/durable && printf final >>/durable")
        assert result.status == 0, result.output
        expected_metadata = metadata(guest)
        if boundary == "sync":
            sync = guest.run("/durability-helper sync")
            assert sync.status == 0, sync.output
        else:
            guest._send("poweroff -n -f\n")
            assert guest.process.wait(timeout=30) == 0
        guest.close()

        check = subprocess.run(["e2fsck", "-fn", image], capture_output=True, text=True)
        assert check.returncode == 0, check.stdout + check.stderr
        dumped = tmp_path / "dumped"
        subprocess.run(["debugfs", "-R", f'dump /durable "{dumped}"', image], check=True)
        assert dumped.read_bytes() == PAYLOAD
        boot(rebooted)
        result = rebooted.run("sha256sum /durable")
        assert result.status == 0 and hashlib.sha256(PAYLOAD).hexdigest() in result.output
        assert metadata(rebooted) == expected_metadata
        sentinel = rebooted.run("sha256sum /sentinel")
        assert sentinel.status == 0 and hashlib.sha256(b"unchanged").hexdigest() in sentinel.output
    except Exception:
        guest.close()
        rebooted.close()
        for phase, run in [("write", guest), ("read", rebooted)]:
            run.save_artifacts(ROOT / "build/test-artifacts", f"ext4-{boundary}-{phase}")
        raise
    finally:
        guest.close()
        rebooted.close()


@pytest.mark.parametrize("boundary", ["sync", "poweroff"])
def test_flush_error_keeps_guest_running(base, kernel_binary, tmp_path, boundary):
    image = tmp_path / "root.ext4"
    shutil.copyfile(base, image)
    config = tmp_path / "blkdebug.conf"
    config.write_text('[inject-error]\nevent = "flush_to_disk"\niotype = "flush"\nerrno = "5"\nonce = "on"\nimmediately = "on"\n')
    guest = session(kernel_binary, image, block_debug=config)
    try:
        boot(guest)
        if boundary == "sync":
            assert guest.run("printf dirty >/fault-file && /durability-helper sync").status == 5
            assert guest.run("/durability-helper sync").status == 0
        else:
            failed = guest.run("printf dirty >/fault-file && poweroff -n -f")
            assert failed.status != 0 and "I/O error" in failed.output, failed.output
            assert guest.run("/bin/true").status == 0
            guest._send("poweroff -n -f\n")
            assert guest.process.wait(timeout=30) == 0
    except Exception:
        guest.close()
        guest.save_artifacts(ROOT / "build/test-artifacts", f"ext4-failed-{boundary}")
        raise
    finally:
        guest.close()
