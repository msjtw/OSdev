//! Kernel-originated requests with owned payload buffers.

use alloc::vec::Vec;
use serverlib::abi::{KERNEL_SENDER_ID, Message};

use crate::{
    KERNEL,
    errno::Errno,
    kernel::Kernel,
    process::{ProcState, Process, signals},
};

use super::super::state::{RequestState, next_request_id};
use super::{channel, find_process, user::cancel_call};

#[derive(Debug)]
pub struct KernelReply {
    pub result: usize,
    pub data: Option<Vec<u8>>,
    pub reply_length: usize,
}

// Enqueue a kernel-originated request, consuming its payload even on failure.
pub fn send(
    kernel: &mut Kernel,
    destination: usize,
    message: Message,
    data: Option<Vec<u8>>,
) -> Result<Option<usize>, Errno> {
    let Kernel {
        process_table,
        ipc_req_id,
        ..
    } = kernel;
    let Some(server) = find_process(process_table, destination) else {
        crate::log::debug!("ipc: dropping kernel message to absent pid {}", destination);
        return Ok(None);
    };
    let id = server
        .ipc
        .inbox
        .push(ipc_req_id, KERNEL_SENDER_ID, message, data)?;
    server.wakeup_on(Some(channel(server)));
    Ok(Some(id))
}

// Perform an interruptible kernel-originated call with an owned payload buffer.
pub fn call(
    proc: &mut Process,
    destination: usize,
    message: Message,
    data: Option<Vec<u8>>,
) -> Result<KernelReply, Errno> {
    {
        let mut kernel = KERNEL.get().unwrap().lock();
        if proc.ipc.pending_call.is_some() {
            return Err(Errno::EAGAIN);
        }
        if proc.fs_caller == 0 && signals::has_interrupting_pending(proc) {
            return Err(Errno::EINTR);
        }
        let id = match send(&mut kernel, destination, message, data)? {
            Some(id) => id,
            None => next_request_id(&mut kernel.ipc_req_id)?,
        };
        proc.ipc.begin_call(destination, id)?;
    }
    loop {
        let mut kernel = KERNEL.get().unwrap().lock();
        let current = proc
            .ipc
            .pending_call
            .expect("kernel IPC call missing request");
        if let Some(reply) = take_reply(&mut kernel, destination, current.id) {
            proc.ipc.finish_call(destination, current.id);
            return Ok(reply);
        }
        if proc.fs_caller == 0 && signals::has_interrupting_pending(proc) {
            cancel_call(&mut kernel, proc);
            return Err(Errno::EINTR);
        }
        unsafe { proc.lock.lock_manual() };
        proc.sleep_channel = Some(channel(proc));
        proc.state = ProcState::Sleeping;
        drop(kernel);
        unsafe { proc.sleep_locked() };
    }
}

// Collect a completed kernel request without blocking, consuming its inbox entry.
pub fn take_reply(kernel: &mut Kernel, destination: usize, id: usize) -> Option<KernelReply> {
    let server = find_process(&mut kernel.process_table, destination)?;
    let request = server.ipc.inbox.get(id)?;
    if request.message.sender != KERNEL_SENDER_ID || request.state != RequestState::Completed {
        return None;
    }
    let result = request.result?;
    let request = server.ipc.inbox.remove(id)?;
    Some(KernelReply {
        result,
        data: request.kernel_data,
        reply_length: request.reply_length,
    })
}
