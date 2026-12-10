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
The pinned fork fixes both. The boot probe verifies the controlled image over
real BLK IPC independently of the writable VFS used by a normal kernel.

## EXT4-007: normal-kernel durability

`tests/test_ext4_durability.py` uses the normal writable mount. The sync case
checks the syscall return before stopping QEMU from the host. The poweroff
case uses `poweroff -n -f` so BusyBox does not issue a preliminary sync.
Both cases compare host dumps and require a clean offline `e2fsck -fn`, then
compare file contents and `statx` metadata after rebooting the same image.
Separate cases inject a one-shot QEMU `blkdebug` flush error, verify the
syscall or shutdown reports the failure, and verify a successful retry.

Validation uses fork revision `b46c4d59898bc49b516577c12612c9c2b3fe8ff1`
and the 32 MiB BusyBox candidate with `filetype extent 64bit sparse_super
large_file`. The focused debug runs passed all four cases; the driver host
suite passed 22 tests.

```sh
# From the repository root
cargo +nightly test --manifest-path driver_blk/Cargo.toml --test host --locked
ROOTFS_PROFILE=write-candidate ./kernel/mkrootfs.sh /path/to/fresh.ext4
# From kernel/
RUSTUP_TOOLCHAIN=nightly uv run pytest -q --kernel-profile=release --rootfs-image=/path/to/fresh.ext4
```

The full release run passed 114 of 117 cases, including all four durability
cases. Three stale tests were corrected: the scheduled-init debugger
breakpoint, the terminal test's IPC stub path, and the VFS test's assumption
that every root was read-only. All three passed when rerun with the same
release profile and base image. No full debug run was required.
