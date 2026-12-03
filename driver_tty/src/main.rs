#![no_std]
#![no_main]

extern crate alloc;

mod pending;
mod progress;
mod readiness;
mod tty;
mod uart;

use serverlib::{
    abi::{SYS_READ, SYS_WRITE},
    error::{Error, Result},
    ipc::{self, transport}, runtime::{self, Args}, syscall, tty as tty_abi,
};
use crate::{
    pending::PendingReads,
    readiness::ReadinessPublisher,
    tty::Tty,
    uart::{CompletionAction, UartTransfers},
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
    let mut reads = PendingReads::default();
    let mut uart = UartTransfers::new(uart_pid);
    let mut readiness = ReadinessPublisher::default();
    if readiness
        .publish(&terminal, tty_abi::mechanisms::publish_readiness)
        .is_err()
    {
        syscall::exit(runtime::EXIT_FAILURE);
    }
    let mut retry_input = true;
    loop {
        // Only the boot-assigned terminal owns automatic hardware input.
        if retry_input && terminal.session_id.is_some() {
            match uart.start_input(|pid, message| unsafe { transport::send(pid, message) }) {
                Ok(()) | Err(Error::ENOMEM) => {}
                Err(_) => syscall::exit(runtime::EXIT_FAILURE),
            }
        }
        let mut retry_output = true;
        let mut settings_reply = None;
        match transport::receive() {
            Ok(ipc::Event::Request(request)) => {
                retry_input = true;
                settings_reply = handle_request(&mut terminal, &mut reads, &mut uart, request);
            }
            Ok(ipc::Event::Completion { id, result }) => {
                retry_output =
                    match uart.complete(id, result, |id, result| transport::reply(id, result, None)) {
                        Ok(CompletionAction::PumpOutput) => {
                            retry_input = true;
                            true
                        }
                        Ok(CompletionAction::WaitForEvent) => {
                            retry_input = true;
                            false
                        }
                        Ok(CompletionAction::InputFailed(error)) => {
                            retry_input = false;
                            if reads.fail(error, transport::reply).is_err() {
                                syscall::exit(runtime::EXIT_FAILURE);
                            }
                            // Retry only after another client/output event, not this error.
                            false
                        }
                        Err(_) => syscall::exit(runtime::EXIT_FAILURE),
                    };
            }
            Err(Error::EINTR) => continue,
            Err(_) => syscall::exit(runtime::EXIT_FAILURE),
        }
        let effects =
            match progress::input(&mut uart, &mut terminal, &mut reads, transport::reply) {
                Ok(effects) => effects,
                Err(_) => syscall::exit(runtime::EXIT_FAILURE),
            };
        if terminal
            .deliver_interrupts(effects.interrupts, tty_abi::mechanisms::signal_group)
            .is_err()
        {
            syscall::exit(runtime::EXIT_FAILURE);
        }
        if readiness
            .publish_then_ack(&terminal, settings_reply, tty_abi::mechanisms::publish_readiness,
                |id| transport::reply(id, Ok(0), None))
            .is_err()
        {
            syscall::exit(runtime::EXIT_FAILURE);
        }
        if retry_output
            && uart
                .pump(
                    |pid, message| unsafe { transport::send(pid, message) },
                    |id, result| transport::reply(id, result, None),
                )
                .is_err()
        {
            syscall::exit(runtime::EXIT_FAILURE);
        }
    }
}

/// Serve local terminal operations and complete copy failures with their original error.
fn handle_request(
    terminal: &mut Tty,
    reads: &mut PendingReads,
    uart: &mut UartTransfers,
    request: ipc::Request,
) -> Option<usize> {
    let mut settings_reply = None;
    if let Err(error) = dispatch(terminal, reads, uart, request, &mut settings_reply) {
        if transport::reply(request.id, Err(error), None).is_ok() {
            return None;
        }
        syscall::exit(runtime::EXIT_FAILURE);
    }
    // The main loop completes reads and publishes final readiness after this event.
    settings_reply
}

/// Dispatch client I/O and terminal ioctls without blocking the event loop.
fn dispatch(
    terminal: &mut Tty,
    reads: &mut PendingReads,
    uart: &mut UartTransfers,
    request: ipc::Request,
    settings_reply: &mut Option<usize>,
) -> Result<()> {
    let message = request.message;
    if matches!(message.operation, SYS_READ | SYS_WRITE) && message.args[2] == 0 {
        return transport::reply(request.id, Ok(0), None);
    }
    if message.operation == SYS_READ {
        return reads.push(request.id, message.args[2]);
    }
    if message.operation == SYS_WRITE {
        return uart.write(request.id, message.args[2], transport::read_payload);
    }
    if message.operation != tty_abi::IOCTL {
        return Err(Error::ENOSYS);
    }
    match message.args[3] {
        tty_abi::TCGETS => transport::reply(request.id, Ok(0), Some(&terminal.termios().to_bytes())),
        tty_abi::TCSETS => {
            if message.args[2] < tty_abi::Termios::SIZE {
                return Err(Error::EINVAL);
            }
            let mut bytes = [0; tty_abi::Termios::SIZE];
            transport::read_payload(request.id, 0, &mut bytes)?;
            terminal.set_termios(tty_abi::Termios::from_bytes(&bytes)?);
            *settings_reply = Some(request.id);
            Ok(())
        }
        tty_abi::TIOCGWINSZ => {
            let mut bytes = [0; 8];
            bytes[..2].copy_from_slice(&24u16.to_ne_bytes());
            bytes[2..4].copy_from_slice(&80u16.to_ne_bytes());
            transport::reply(request.id, Ok(0), Some(&bytes))
        }
        tty_abi::TIOCGPGRP => transport::reply(
            request.id,
            Ok(0),
            Some(&(terminal.foreground_pgid.unwrap_or(0) as u32).to_ne_bytes()),
        ),
        tty_abi::TIOCSPGRP => {
            if message.args[2] < 4 {
                return Err(Error::EINVAL);
            }
            let mut bytes = [0; 4];
            transport::read_payload(request.id, 0, &mut bytes)?;
            terminal.set_foreground(
                request.id,
                u32::from_ne_bytes(bytes) as usize,
                tty_abi::mechanisms::caller_session,
                tty_abi::mechanisms::validate_foreground,
            )?;
            transport::reply(request.id, Ok(0), None)
        }
        _ => Err(Error::ENOTTY),
    }
}
