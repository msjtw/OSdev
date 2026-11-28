"""Run the production VFS gate with deterministic host scheduling boundaries."""
import subprocess
from conftest import ROOT


def test_vfs_gate(tmp_path):
    binary = tmp_path / "vfs-gate"
    subprocess.run([
        "rustc", "--edition", "2024", "--test",
        str(ROOT / "tests/host/vfs_gate.rs"), "-o", str(binary),
    ], check=True)
    subprocess.run([str(binary)], check=True, timeout=10)
