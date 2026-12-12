### Hello, World of {os_name}!

## Building BusyBox (RISC-V 32-bit, musl)

BusyBox is pinned to upstream **1.38.0**. Needs a
`riscv32-unknown-linux-musl-` cross-toolchain.

From the repository root:

```sh
git submodule update --init --recursive
cp configs/busybox.config busybox-1.38.0/.config
make -C busybox-1.38.0 oldconfig
make -C busybox-1.38.0 -j"$(nproc)"
```

The saved configuration builds a statically linked RV32 executable using musl.
The binary is `busybox-1.38.0/busybox`.

To create the kernel's writable BusyBox root image (requires `mkfs.ext4` from
e2fsprogs):

```sh
./kernel/mkrootfs.sh
```

The builder refuses to replace an existing image. To use a different image:

```sh
./kernel/mkrootfs.sh /path/to/new-root.ext4
(cd kernel && ROOTFS_IMAGE=/path/to/new-root.ext4 cargo +nightly run --release)
```

The kernel expects this image format. Older journaled root images must be
rebuilt or replaced with a new image. A supported image attached through a
read-only block device still mounts read-only.


### Changing the configuration

```sh
make -C busybox-1.38.0 menuconfig
cp busybox-1.38.0/.config configs/busybox.config
```
