"""Host coverage of inactive BLK timer bookkeeping; no fake boot server."""

import subprocess

from conftest import ROOT


def test_blk_poll_bookkeeping(tmp_path):
    binary = tmp_path / "blk-poll"
    subprocess.run([
        "rustc", "+nightly", "--edition", "2024", "--test",
        str(ROOT / "tests/host/blk_poll.rs"), "-o", str(binary),
    ], check=True)
    subprocess.run([str(binary)], check=True)
