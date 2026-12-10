import subprocess

from conftest import ROOT


def test_ext4_transfer(tmp_path):
    binary = tmp_path / "ext4-transfer"
    subprocess.run([
        "rustc", "--edition", "2024", "--test",
        str(ROOT / "tests/host/ext4_transfer.rs"), "-o", str(binary),
    ], check=True)
    subprocess.run([binary], check=True)
