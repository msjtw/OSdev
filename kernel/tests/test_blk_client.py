"""Host checks of production block client validation, not boot integration."""
import subprocess
from conftest import ROOT


def test_blk_client(tmp_path):
    binary = tmp_path / "blk-client"
    subprocess.run([
        "rustc", "--edition", "2024", "--test",
        str(ROOT / "tests/host/blk_client.rs"), "-o", str(binary),
    ], check=True)
    subprocess.run([str(binary)], check=True)
