# RV32 ext4 write and persistence tests

The historical M-004 boot probe established that the pinned fork fixes the
RV32 growth limit and early-overwrite arithmetic. The probe has been retired;
normal kernel tests now cover early and cross-block overwrites, regular-file
creation, append, truncate/regrow, and out-of-space behavior.

From `kernel/`, with the kernel Rust toolchain, QEMU, e2fsprogs, Clang and a
built BusyBox:

```sh
RUSTUP_TOOLCHAIN=nightly uv run pytest --kernel-profile=release -v tests/test_ext4_mount.py tests/test_ext4_durability.py
```

The tests build separate disposable images with `mkrootfs.sh`. The default
32 MiB image is the only supported ext4 profile: 4 KiB blocks, 256-byte inodes,
`filetype extent 64bit sparse_super large_file`. Here `64bit` describes ext4's
on-disk group descriptors and does not require an RV64 kernel.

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
./kernel/mkrootfs.sh /path/to/fresh.ext4
# From kernel/
RUSTUP_TOOLCHAIN=nightly uv run pytest -q --kernel-profile=release --rootfs-image=/path/to/fresh.ext4
```

The original EXT4-007 release run passed 114 of 117 cases, including all four durability
cases. Three stale tests were corrected: the scheduled-init debugger
breakpoint, the terminal test's IPC stub path, and the VFS test's assumption
that every root was read-only. All three passed when rerun with the same
release profile and base image. No full debug run was required.

The current kernel pins `ext4_rs` at `890387ffc42cbadecefc493db679e9da11da5dea`.
The fork's image regression checks that overwrite and append use fewer block
callbacks than the old separate inode lookup and timestamp update.
