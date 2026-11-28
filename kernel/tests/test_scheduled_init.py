"""Scheduled init ordering and fail-stop behavior, without kernel test hooks."""
import os
import shutil
import subprocess

import pytest

from conftest import ROOT
from qemu_harness import QemuSession
from test_ipc import _run_ipc_program

pytestmark = pytest.mark.qemu


def test_orphan_is_adopted_by_pid_one(tmp_path, kernel_binary, rootfs_image, request):
    _run_ipc_program("init_orphan.c", 0, "INIT_ORPHAN_OK", tmp_path,
                     kernel_binary, rootfs_image, request)


def test_init_mounts_after_scheduler_and_keeps_pid_one(qemu):
    transcript = qemu.transcript
    assert transcript.index("into the schedulervere") < transcript.index(
        "init: scheduled PID 1 startup"
    ) < transcript.index("ext4: mounted root")
    result = qemu.run('test "$$" -eq 1 && cat /lorem.txt && /bin/true')
    assert result.status == 0, result.output
    assert "Lorem ipsum" in result.output


def test_missing_busybox_fails_in_scheduled_init(
    tmp_path, kernel_binary, rootfs_image, request
):
    image = tmp_path / "missing-init.ext4"
    shutil.copy2(rootfs_image, image)
    subprocess.run(["debugfs", "-w", "-R", "rm /bin/busybox", str(image)],
                   check=True, capture_output=True)
    session = QemuSession(
        kernel=kernel_binary, image=image,
        qemu=os.environ.get("QEMU_SYSTEM_RISCV32", "qemu-system-riscv32"),
        boot_timeout=request.config.getoption("--qemu-boot-timeout"),
    )
    try:
        session.start()
        session._wait_for(b"failed to exec busybox", session.boot_timeout)
        assert session.transcript.index("into the schedulervere") < session.transcript.index(
            "init: scheduled PID 1 startup"
        )
        assert session.process.wait(timeout=5) == 0
    finally:
        session.close()
