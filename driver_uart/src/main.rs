#![no_std]
#![no_main]

extern crate alloc;

mod service;
mod uart;

use crate::{service::Service, uart::Uart};
use serverlib::{
    error::Error,
    ipc::{self, transport},
    runtime::{self, Args},
    syscall,
};

serverlib::entry!(run);

fn run(args: Args) -> ! {
    if !matches!(args.len(), 2 | 3) {
        syscall::exit(runtime::EXIT_USAGE);
    }
    let address = match args.parse_usize(1) {
        Ok(address) => address,
        Err(_) => syscall::exit(runtime::EXIT_USAGE),
    };
    let tty_pid = if args.len() == 3 {
        match args.parse_usize(2) {
            Ok(pid) if pid != 0 => Some(pid),
            _ => syscall::exit(runtime::EXIT_USAGE),
        }
    } else {
        None
    };
    let uart = unsafe { Uart::new(address) };
    let mut service = Service::new(tty_pid);
    loop {
        let request = match transport::receive() {
            Ok(ipc::Event::Request(request)) => request,
            Ok(ipc::Event::Completion { .. }) => syscall::exit(runtime::EXIT_FAILURE),
            Err(Error::EINTR) => continue,
            Err(_) => syscall::exit(runtime::EXIT_FAILURE),
        };
        if service
            .handle_request(request, &uart, transport::read_payload, transport::reply)
            .is_err()
        {
            syscall::exit(runtime::EXIT_FAILURE);
        }
    }
}
