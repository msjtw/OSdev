#![no_std]
#![cfg_attr(
    all(
        feature = "userspace",
        any(target_arch = "riscv32", target_arch = "riscv64")
    ),
    feature(alloc_error_handler)
)]

#[cfg(feature = "userspace")]
extern crate alloc;

// servers
pub mod blk;
pub mod tty;
pub mod uart;

// helpers
pub mod abi;
pub mod error;
pub mod runtime;

#[cfg(feature = "userspace")]
pub mod allocator;
#[cfg(feature = "userspace")]
pub mod ipc;

#[cfg(all(
    feature = "userspace",
    any(target_arch = "riscv32", target_arch = "riscv64")
))]
pub mod syscall;
