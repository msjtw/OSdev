"""External-debugger runner. No changes to production binaries or authorization."""
import os
from pathlib import Path
import subprocess
import tempfile

from qemu_harness import QemuSession


def build_symbols(root, target):
    subprocess.run(
        ["cargo", "build", "--release", "--target-dir", str(target)],
        cwd=root, env=dict(os.environ, CARGO_PROFILE_RELEASE_DEBUG="2"), check=True,
    )
    return target / "riscv32ima-unknown-none-elf/release/main"


def run_debugger(binary, image, commands, artifacts, guest_command=None):
    artifacts.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="blk030-", dir="/tmp/opencode") as directory:
        socket = Path(directory) / "gdb"
        script = artifacts / "commands.gdb"
        script.write_text(
            "set pagination off\nset confirm off\nset remotetimeout 10\nset python print-stack full\n"
            "set tcp auto-retry on\n"
            f"target remote {socket}\n" + commands + "\ndetach\nquit\n"
        )
        session = QemuSession(
            kernel=binary, image=image, gdb_socket=socket, start_paused=True,
            qemu=os.environ.get("QEMU_SYSTEM_RISCV32", "qemu-system-riscv32"),
        )
        try:
            session.start()
            debugger = subprocess.Popen(
                ["gdb", "--batch", "-nx", str(binary), "-x", str(script)],
                stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
            )
            try:
                if guest_command is not None:
                    session.boot()
                    session._send(guest_command + "; printf 'BLK030_GUEST_DONE:%s\\n' \"$?\"\n")
                stdout, stderr = debugger.communicate(timeout=90)
                (artifacts / "gdb.log").write_text(stdout + stderr)
                assert debugger.returncode == 0, stdout + stderr
                if guest_command is not None:
                    session._wait_for(b"BLK030_GUEST_DONE:0", 20)
                return stdout
            finally:
                if debugger.poll() is None:
                    debugger.kill()
                    stdout, stderr = debugger.communicate()
                    (artifacts / "gdb.log").write_text(stdout + stderr)
        finally:
            session.close()
            (artifacts / "serial.log").write_text(session.transcript)
