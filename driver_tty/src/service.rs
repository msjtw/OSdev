use crate::{
    pending::PendingReads,
    progress,
    readiness::ReadinessPublisher,
    tty::Tty,
    uart::{CompletionAction, UartTransfers},
};
use serverlib::{
    abi::{SYS_READ, SYS_WRITE},
    error::{Error, Result},
    ipc::{self, Event, transport},
    tty as tty_abi,
};

pub struct Service {
    terminal: Tty,
    reads: PendingReads,
    uart: UartTransfers,
    readiness: ReadinessPublisher,
    retry_input: bool,
}

impl Service {
    pub fn new(terminal: Tty, uart_pid: usize) -> Result<Self> {
        let mut readiness = ReadinessPublisher::default();
        readiness.publish(&terminal, tty_abi::mechanisms::publish_readiness)?;
        Ok(Self {
            terminal,
            reads: PendingReads::default(),
            uart: UartTransfers::new(uart_pid),
            readiness,
            retry_input: true,
        })
    }

    pub fn before_receive(&mut self) -> Result<()> {
        // Only the boot-assigned terminal owns automatic hardware input.
        if self.retry_input && self.terminal.session_id.is_some() {
            match self
                .uart
                .start_input(|pid, message| unsafe { transport::send(pid, message) })
            {
                Ok(()) | Err(Error::ENOMEM) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    pub fn handle_event(&mut self, event: Event) -> Result<()> {
        let mut settings_reply = None;
        let retry_output = match event {
            Event::Request(request) => {
                self.retry_input = true;
                if let Err(error) = dispatch(
                    &mut self.terminal,
                    &mut self.reads,
                    &mut self.uart,
                    request,
                    &mut settings_reply,
                ) {
                    transport::reply(request.id, Err(error), None)?;
                }
                true
            }
            Event::Completion { id, result } => {
                let action = self
                    .uart
                    .complete(id, result, |id, result| transport::reply(id, result, None))?;
                self.retry_input = true;
                match action {
                    CompletionAction::PumpOutput => true,
                    CompletionAction::WaitForEvent => false,
                    CompletionAction::InputFailed(error) => {
                        // Retry only after another client or output event.
                        self.retry_input = false;
                        self.reads.fail(error, transport::reply)?;
                        false
                    }
                }
            }
        };
        let effects = progress::input(
            &mut self.uart,
            &mut self.terminal,
            &mut self.reads,
            transport::reply,
        )?;
        self.terminal
            .deliver_interrupts(effects.interrupts, tty_abi::mechanisms::signal_group)?;
        self.readiness.publish_then_ack(
            &self.terminal,
            settings_reply,
            tty_abi::mechanisms::publish_readiness,
            |id| transport::reply(id, Ok(0), None),
        )?;
        if retry_output {
            self.uart.pump(
                |pid, message| unsafe { transport::send(pid, message) },
                |id, result| transport::reply(id, result, None),
            )?;
        }
        Ok(())
    }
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
        tty_abi::TCGETS => {
            transport::reply(request.id, Ok(0), Some(&terminal.termios().to_bytes()))
        }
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
