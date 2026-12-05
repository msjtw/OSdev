use crate::process::Process;
use crate::virtmemory::{PAGESIZE, PTE_R, PTE_U, PTE_W, UART};
use alloc::{format, vec};

const UART_IMAGE: &[u8] = include_bytes!(
    "../../../../driver_uart/target/riscv32ima-unknown-none-elf/release/uart_driver"
);

pub(crate) fn prepare(uart: &mut Process, tty_pid: usize) {
    let uart_address = format!("{UART:#x}");
    uart.kexec_bytes(
        UART_IMAGE,
        vec!["uart", &uart_address, &format!("{tty_pid}")],
    )
    .expect("failed to exec uart");
    // map the uart page
    uart.pagetable
        .pagetable
        .map(UART, UART, PAGESIZE, PTE_U | PTE_R | PTE_W)
        .expect("failed to map UART");
}
