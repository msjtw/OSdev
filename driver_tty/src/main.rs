#![no_std]
#![no_main]

extern crate alloc;

mod pending;
mod progress;
mod readiness;
mod tty;
mod uart;

mod service;

use crate::{service::Service, tty::Tty};
use serverlib::{
    error::Error,
    ipc::transport,
    runtime::{self, Args},
    syscall,
};

serverlib::entry!(run);

/// Validate startup configuration and serve requests through the shared event loop.
fn run(args: Args) -> ! {
    if !matches!(args.len(), 2 | 4) {
        syscall::exit(runtime::EXIT_USAGE);
    }
    let uart_pid = match args.parse_usize(1) {
        Ok(pid) if pid != 0 => pid,
        _ => syscall::exit(runtime::EXIT_USAGE),
    };
    let mut terminal = Tty::default();
    if args.len() == 4 {
        let sid = args.parse_usize(2).unwrap_or(0);
        let pgid = args.parse_usize(3).unwrap_or(0);
        if sid == 0 || pgid == 0 {
            syscall::exit(runtime::EXIT_USAGE);
        }
        terminal.session_id = Some(sid);
        terminal.foreground_pgid = Some(pgid);
    }
    let mut service =
        Service::new(terminal, uart_pid).unwrap_or_else(|_| syscall::exit(runtime::EXIT_FAILURE));
    loop {
        if service.before_receive().is_err() {
            syscall::exit(runtime::EXIT_FAILURE);
        }
        match transport::receive() {
            Ok(event) => {
                if service.handle_event(event).is_err() {
                    syscall::exit(runtime::EXIT_FAILURE);
                }
            }
            Err(Error::EINTR) => continue,
            Err(_) => syscall::exit(runtime::EXIT_FAILURE),
        }
    }
}
