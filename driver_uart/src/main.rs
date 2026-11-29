#![no_std]
#![no_main]

extern crate alloc;

use serverlib::{
    error::Error,
    ipc::{self, transport},
    runtime::{self, Args},
    syscall,
    uart::POLL,
};
use uart_driver::{service::Service, uart::Uart};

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
        if let Err(error) =
            service.accept(request, &uart, transport::read_payload, transport::reply)
        {
            if transport::reply(request.id, Err(error), None).is_err() {
                syscall::exit(runtime::EXIT_FAILURE);
            }
        } else if request.message.operation != POLL
            && service.progress(&uart, transport::reply).is_err()
        {
            syscall::exit(runtime::EXIT_FAILURE);
        }
    }
}
