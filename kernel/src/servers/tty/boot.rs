use crate::process::Process;
use alloc::{format, vec};

const TTY_IMAGE: &[u8] =
    include_bytes!("../../../../driver_tty/target/riscv32ima-unknown-none-elf/release/tty_driver");

pub(crate) fn prepare(
    tty: &mut Process,
    uart_pid: usize,
    terminal_sid: usize,
    foreground_pgid: usize,
) {
    let terminal_sid_arg = format!("{terminal_sid}");
    let foreground_arg = format!("{foreground_pgid}");
    tty.kexec_bytes(
        TTY_IMAGE,
        vec![
            "tty",
            &format!("{uart_pid}"),
            &terminal_sid_arg,
            &foreground_arg,
        ],
    )
    .expect("failed to exec tty");
}
