# M-004 / EXT4-005: RV32 ext4 write probe

From `kernel/`, with the kernel Rust toolchain, QEMU, e2fsprogs and a built
BusyBox:

```sh
RUSTUP_TOOLCHAIN=nightly uv run pytest -v tests/test_fs_write_probe.py
```

The test uses `mkrootfs.sh` with `ROOTFS_PROFILE=write-candidate` to build a
separate 32 MiB BusyBox image, then copies and seeds it with `debugfs`. The
probe runs only in an `fs-write-probe` build, on a write-eligible filesystem
on a writable BLK device, with the exact fixture token in `/m004-marker`.
The mount gate protects the probe's temporary write permission. Once the
permission has been revoked, an explicit BLK flush must succeed before the
kernel prints `M004_WRITE_PROBE_OK`. Ordinary filesystem writes return `EROFS`.

The guest verifies an early overwrite, a cross-block overwrite, two files
created and grown in multiple writes, truncate and regrowth with a zero-filled
gap, a short write followed by `ENOSPC`, and an unchanged sentinel. Host
prefilling leaves enough space to exercise exhaustion without allocating a
large buffer or transferring the entire image in the guest.

RV32 QEMU passed in **debug and release**: with QEMU stopped, byte-for-byte
`debugfs` dumps matched and `e2fsck -fn` returned 0. A normal kernel then
booted the same image and verified all results from BusyBox. The unmarked
candidate also booted with the probe build and stayed byte-for-byte unchanged.
Failure images and serial logs are saved under `kernel/build/test-artifacts/`.

The original M-004 probe was blocked by the old library's 16 GiB size limit
narrowing to zero on RV32 and an unsigned subtraction in overwrite allocation.
The pinned fork fixes both. This verifies the controlled image over real BLK
IPC; writable `openat` and VFS remain EXT4-006 work.
