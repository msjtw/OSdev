"""M-020 acceptance checks through the syscall-facing VFS boundary."""

import pytest


pytestmark = pytest.mark.qemu


def test_vfs_directory_and_root_file_io(qemu):
    directory = qemu.run("ls -1 --color=never /")
    assert directory.status == 0
    assert "lorem.txt" in directory.output

    mounts = qemu.run("cat /proc/mounts")
    assert mounts.status == 0
    writable = "rootfs / ext4 rw 0 0" in mounts.output
    write = qemu.run("printf changed >/lorem.txt")
    assert (write.status == 0) == writable

    read = qemu.run("cat /lorem.txt")
    assert read.status == 0
    assert ("changed" if writable else "Lorem ipsum dolor sit amet") in read.output
