Note, the regression tests are vibe-coded.
So they don't prove anything; not that normal tests prove anything.

For faster full runs, use `python -m pytest --kernel-profile=release`.
The default remains `debug`; this option selects both the kernel and the
common-runtime regression clients. Embedded BLK/UART/TTY drivers remain release
builds through their existing build scripts.
Use `--durations=20` to report the slowest cases.

Rust runtime clients reuse Cargo artifacts in `build/test-targets`, separated by
toolchain, target, profile, linker flags (including heap size), features and pytest
worker. Cargo still checks source changes on every build. Test images and QEMU
processes remain isolated; this does not promise safe parallel suite execution.
Independent pytest invocations sharing a checkout should not run concurrently.

For BLK acceptance commands, evidence limits and the final production ownership/
protocol/DMA/startup/locking contract, see [BLK_ACCEPTANCE.md](BLK_ACCEPTANCE.md).
Use an explicitly generated fresh BusyBox-only image with `--rootfs-image`;
the default fixture reuses `build/rootfs.ext4` if it already exists.

The QEMU concurrent-client case is a real-descriptor smoke test: its pipe
announcement and settling delay do not establish the exact TTY read-enqueue point.
`driver_tty/tests/concurrent.rs` deterministically checks retained reads alongside
writes/settings using actual components and IPC callbacks, without sleeps. Those
host tests do not exercise Linux descriptor dispatch or the executable event loop.
