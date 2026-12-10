"""RV32 ext4 mutations and offline integrity through the real BLK server."""

import hashlib
import os
import re
from shutil import copyfile
import subprocess

import pytest

from conftest import ROOT
from qemu_harness import QemuSession

pytestmark = pytest.mark.qemu
BLOCK = 4096
TARGET = "riscv32ima-unknown-none-elf"


def debugfs(image, command, *, write=False):
    return subprocess.check_output(
        ["debugfs", *(["-w"] if write else []), "-R", command, image], text=True,
    )


def install(image, tmp_path, name, data):
    source = tmp_path / name
    source.write_bytes(data)
    assert "Allocated inode:" in debugfs(image, f'write "{source}" /{name}', write=True)


def free_blocks(image):
    header = subprocess.check_output(
        ["dumpe2fs", "-h", image], text=True, env={**os.environ, "LC_ALL": "C"},
    )
    return int(re.search(r"^Free blocks:\s+(\d+)$", header, re.M)[1])


@pytest.fixture(scope="module")
def candidate(tmp_path_factory):
    image = tmp_path_factory.mktemp("m004-base") / "root.ext4"
    subprocess.run([ROOT / "mkrootfs.sh", image], check=True,
                   env={**os.environ, "ROOTFS_PROFILE": "write-candidate"})
    return image


def build(profile, target, *, probe):
    options = ["--release"] if profile == "release" else []
    if probe:
        options += ["--features", "fs-write-probe"]
    subprocess.run(["cargo", "build", "--locked", "--target-dir", target, *options],
                   cwd=ROOT, check=True)
    return target / TARGET / profile / "main"


def session(kernel, image, *, read_only=False):
    return QemuSession(kernel=kernel, image=image, read_only=read_only, boot_timeout=90, command_timeout=30,
                       qemu=os.environ.get("QEMU_SYSTEM_RISCV32", "qemu-system-riscv32"))


@pytest.mark.parametrize("profile", ["debug", "release"])
def test_ext4_write_probe(candidate, profile, tmp_path, server_target_dir):
    probe = build(profile, server_target_dir(TARGET, profile, "", ("fs-write-probe",)), probe=True)
    normal = build(profile, ROOT / "target", probe=False)
    image = tmp_path / "probe.ext4"
    copyfile(candidate, image)
    install(image, tmp_path, "m004-seed", b"A" * (3 * BLOCK))
    install(image, tmp_path, "m004-sentinel", b"sentinel")
    install(image, tmp_path, "m004-marker", b"EXT4-005-DISPOSAL")
    install(image, tmp_path, "m004-padding", b"P" * ((free_blocks(image) - 48) * BLOCK))
    available = free_blocks(image)
    assert 20 <= available <= 48

    guest = session(probe, image)
    readback = None
    try:
        guest.start()
        guest._wait_for(b"M004_WRITE_PROBE_OK", 180)
        guest.close()
        fill_size = int(re.search(r"M004_FILL_BYTES=(\d+)", guest.transcript)[1])
        assert 0 < fill_size < 64 * BLOCK
        assert free_blocks(image) == 0
        seed = bytearray(b"A" * (3 * BLOCK))
        seed[7:12] = b"early"
        seed[BLOCK - 3:BLOCK + 8] = b"cross-block"
        expected = {
            "m004-seed": seed,
            "m004-first": b"B" * 13 + bytes(2 * BLOCK - 15) + b"regrown",
            "m004-second": b"C" * (2 * BLOCK + 13),
            "m004-fill": b"F" * fill_size,
            "m004-sentinel": b"sentinel",
        }
        for name, data in expected.items():
            destination = tmp_path / f"dump-{name}"
            debugfs(image, f'dump /{name} "{destination}"')
            assert destination.read_bytes() == data, name
        check = subprocess.run(["e2fsck", "-fn", image], capture_output=True, text=True)
        assert check.returncode == 0, check.stdout + check.stderr

        readback = session(normal, image, read_only=True)
        readback.start()
        readback._wait_for(b"/ #", 90)
        for name, data in expected.items():
            result = readback.run(f"sha256sum /{name}")
            assert result.status == 0 and hashlib.sha256(data).hexdigest() in result.output
        denied = readback.run("printf x >/m004-denied")
        assert denied.status != 0 and "Read-only file system" in denied.output
    except Exception:
        guest.close()
        if readback is not None:
            readback.close()
        guest.save_artifacts(ROOT / "build/test-artifacts", f"m004-{profile}-probe")
        if readback is not None:
            readback.save_artifacts(ROOT / "build/test-artifacts", f"m004-{profile}-readback")
        raise
    finally:
        guest.close()
        if readback is not None:
            readback.close()


def test_probe_without_marker_leaves_image_unchanged(candidate, tmp_path, server_target_dir):
    image = tmp_path / "unmarked.ext4"
    copyfile(candidate, image)
    probe = build("debug", server_target_dir(TARGET, "debug", "", ("fs-write-probe",)), probe=True)
    guest = session(probe, image)
    try:
        guest.start()
        guest._wait_for(b"/ #", 90)
        assert "M004_WRITE_PROBE_OK" not in guest.transcript
        guest.close()
        assert image.read_bytes() == candidate.read_bytes()
    except Exception:
        guest.close()
        guest.save_artifacts(ROOT / "build/test-artifacts", "m004-unmarked")
        raise
    finally:
        guest.close()
