use crate::uart::Uart;
use alloc::{collections::VecDeque, vec::Vec};
use serverlib::{
    abi::{KERNEL_SENDER_ID, Message, SYS_READ, SYS_WRITE},
    error::{Error, Result},
    ipc::{
        Request,
        service::{copy_owned_payload, reply_with_fallback},
    },
    uart::POLL,
};

// Validate stamped sender identity before any operation state or hardware access.
fn authorize(message: &Message, tty_pid: Option<usize>) -> Result<()> {
    if message.operation == POLL {
        return if message.sender == KERNEL_SENDER_ID {
            Ok(())
        } else {
            Err(Error::EPERM)
        };
    }
    if message.sender == KERNEL_SENDER_ID || Some(message.sender) == tty_pid {
        Ok(())
    } else {
        Err(Error::EPERM)
    }
}

// Drain currently available bytes, reserving before consuming and returning partial progress.
fn drain(uart: &Uart, count: usize, buffer: &mut Vec<u8>) -> Result<usize> {
    buffer.clear();
    while buffer.len() < count && uart.data_ready() {
        if buffer.try_reserve(1).is_err() {
            return if buffer.is_empty() {
                Err(Error::ENOMEM)
            } else {
                Ok(buffer.len())
            };
        }
        // Reserve before consuming a byte so exhaustion cannot lose input.
        buffer.push(uart.read_byte());
    }
    Ok(buffer.len())
}

#[derive(Clone, Copy, Debug)]
struct PendingRead {
    id: usize,
    count: usize,
}

#[derive(Debug)]
struct PendingWrite {
    id: usize,
    bytes: Vec<u8>,
}

#[derive(Debug)]
pub struct Service {
    tty_pid: Option<usize>,
    reads: VecDeque<PendingRead>,
    writes: VecDeque<PendingWrite>,
    scratch: Vec<u8>,
}

impl Service {
    pub fn handle_request(
        &mut self,
        request: Request,
        uart: &Uart,
        copy: impl FnMut(usize, usize, &mut [u8]) -> Result<usize>,
        mut reply: impl FnMut(usize, Result<usize>, Option<&[u8]>) -> Result<()>,
    ) -> Result<()> {
        if let Err(error) = self.accept(request, uart, copy, &mut reply) {
            return reply(request.id, Err(error), None);
        }
        if request.message.operation != POLL {
            self.progress(uart, reply)?;
        }
        Ok(())
    }

    pub fn new(tty_pid: Option<usize>) -> Self {
        Self {
            tty_pid,
            reads: VecDeque::new(),
            writes: VecDeque::new(),
            scratch: Vec::new(),
        }
    }

    /// Accept requests without waiting for hardware, progressing work before polling acknowledgement.
    pub fn accept(
        &mut self,
        request: Request,
        uart: &Uart,
        copy: impl FnMut(usize, usize, &mut [u8]) -> Result<usize>,
        mut reply: impl FnMut(usize, Result<usize>, Option<&[u8]>) -> Result<()>,
    ) -> Result<()> {
        let message = request.message;
        authorize(&message, self.tty_pid)?;
        let count = message.args[2];
        match message.operation {
            POLL => {
                self.progress(uart, &mut reply)?;
                reply(request.id, Ok(0), None)
            }
            SYS_READ if message.sender == KERNEL_SENDER_ID || count == 0 => {
                let result = drain(uart, count, &mut self.scratch);
                let data = if result.is_ok() {
                    Some(self.scratch.as_slice())
                } else {
                    None
                };
                reply_with_fallback(&mut reply, request.id, result, data)
            }
            SYS_READ => {
                self.reads.try_reserve(1).map_err(|_| Error::ENOMEM)?;
                self.reads.push_back(PendingRead {
                    id: request.id,
                    count,
                });
                Ok(())
            }
            SYS_WRITE if count == 0 => reply(request.id, Ok(0), None),
            SYS_WRITE => {
                self.writes.try_reserve(1).map_err(|_| Error::ENOMEM)?;
                let bytes = copy_owned_payload(request.id, count, copy)?;
                self.writes.push_back(PendingWrite {
                    id: request.id,
                    bytes,
                });
                Ok(())
            }
            _ => Err(Error::ENOSYS),
        }
    }

    /// Progress owned writes and FIFO reads without waiting for input or transmitter readiness.
    pub fn progress(
        &mut self,
        uart: &Uart,
        mut reply: impl FnMut(usize, Result<usize>, Option<&[u8]>) -> Result<()>,
    ) -> Result<()> {
        while let Some(write) = self.writes.front() {
            // QEMU completes direct output here, not when the request is accepted.
            uart.write(&write.bytes);
            reply_with_fallback(&mut reply, write.id, Ok(write.bytes.len()), None)?;
            self.writes.pop_front();
        }
        while let Some(read) = self.reads.front().copied() {
            if !uart.data_ready() {
                break;
            }
            let result = drain(uart, read.count, &mut self.scratch);
            let data = if result.is_ok() {
                Some(self.scratch.as_slice())
            } else {
                None
            };
            reply_with_fallback(&mut reply, read.id, result, data)?;
            self.reads.pop_front();
        }
        Ok(())
    }
}
