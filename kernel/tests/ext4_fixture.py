"""Host helpers for disposable ext4 images."""

import os
import re
import subprocess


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
