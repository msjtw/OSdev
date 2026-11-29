use crate::{
    abi,
    error::{Result, decode, encode},
    syscall::syscall,
};

use super::{Event, Message, Request};

pub fn cancel(id: usize) -> Result<()> {
    decode(unsafe { syscall(abi::SYS_IPC_CANCEL, [id, 0, 0, 0, 0, 0]) }).map(|_| ())
}

pub unsafe fn submit(destination: usize, message: &Message) -> Result<usize> {
    decode(unsafe {
        syscall(
            abi::SYS_IPC_SUBMIT,
            [destination, message as *const Message as usize, 0, 0, 0, 0],
        )
    })
}

pub fn receive_event() -> Result<Event> {
    let mut event = abi::IpcEvent::default();
    decode(unsafe {
        syscall(
            abi::SYS_IPC_RECEIVE_EVENT,
            [&mut event as *mut abi::IpcEvent as usize, 0, 0, 0, 0, 0],
        )
    })?;
    event.try_into()
}

pub fn receive() -> Result<Request> {
    let mut message = Message::default();
    let id = decode(unsafe {
        syscall(
            abi::SYS_IPC_RECEIVE,
            [&mut message as *mut Message as usize, 0, 0, 0, 0, 0],
        )
    })?;
    Ok(Request { id, message })
}

pub unsafe fn call(destination: usize, message: &Message) -> Result<usize> {
    decode(unsafe {
        syscall(
            abi::SYS_IPC_CALL,
            [destination, message as *const Message as usize, 0, 0, 0, 0],
        )
    })
}

pub fn read_payload(id: usize, offset: usize, destination: &mut [u8]) -> Result<usize> {
    decode(unsafe {
        syscall(
            abi::SYS_IPC_READ_PAYLOAD,
            [
                id,
                offset,
                destination.as_mut_ptr() as usize,
                destination.len(),
                0,
                0,
            ],
        )
    })
}

pub fn reply(id: usize, result: Result<usize>, data: Option<&[u8]>) -> Result<()> {
    let (source, length) = match data {
        Some(bytes) => (bytes.as_ptr() as usize, bytes.len()),
        None => (0, 0),
    };
    decode(unsafe {
        syscall(
            abi::SYS_IPC_REPLY,
            [id, encode(result), source, length, 0, 0],
        )
    })
    .map(|_| ())
}
