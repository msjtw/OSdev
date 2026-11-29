//! Application-originated requests and outgoing-operation cancellation.

use serverlib::abi::Message;

use crate::{
    KERNEL,
    errno::Errno,
    kernel::Kernel,
    process::{ProcState, Process, signals},
};

use super::super::state::next_request_id;
use super::{channel, find_process, remove_destination_request};

// Cancel the current blocking call and revoke its destination request.
// Also used by kernel-originated calls running on behalf of a process.
pub fn cancel_call(kernel: &mut Kernel, proc: &mut Process) {
    let Some(current) = proc.ipc.pending_call else {
        return;
    };
    remove_destination_request(kernel, proc, current);
    proc.ipc.finish_call(current.destination, current.id);
}

// Revoke one caller-owned outbox entry and discard any unconsumed completion.
pub fn cancel(kernel: &mut Kernel, proc: &mut Process, id: usize) -> Result<(), Errno> {
    let current = proc.ipc.outbox.remove(id).ok_or(Errno::ESRCH)?;
    remove_destination_request(kernel, proc, current);
    Ok(())
}

// Revoke every outbox entry without allocating during exit or exec.
pub fn cancel_outbox(kernel: &mut Kernel, proc: &mut Process) {
    while let Some(current) = proc.ipc.outbox.pop() {
        remove_destination_request(kernel, proc, current);
    }
}

// Enqueue a user request using its previously allocated ID.
fn enqueue(
    kernel: &mut Kernel,
    proc: &mut Process,
    destination: usize,
    id: usize,
    message: Message,
) -> Result<(), Errno> {
    let sender = proc.pid.ok_or(Errno::ESRCH)?;
    if destination == sender {
        proc.ipc.inbox.push_with_id(id, sender, message, &mut None)
    } else {
        if let Some(server) = find_process(&mut kernel.process_table, destination) {
            server
                .ipc
                .inbox
                .push_with_id(id, sender, message, &mut None)?;
            server.wakeup_on(Some(channel(server)));
        }
        Ok(())
    }
}

// Send a user request and wait interruptibly for its raw reply result.
pub fn call(proc: &mut Process, destination: usize, message: Message) -> Result<usize, Errno> {
    {
        let mut kernel = KERNEL.get().unwrap().lock();
        if proc.ipc.pending_call.is_some() {
            return Err(Errno::EAGAIN);
        }
        if signals::has_interrupting_pending(proc) {
            return Err(Errno::EINTR);
        }
        let id = next_request_id(&mut kernel.ipc_req_id)?;
        enqueue(&mut kernel, proc, destination, id, message)?;
        proc.ipc.begin_call(destination, id)?;
    }

    loop {
        let mut kernel = KERNEL.get().unwrap().lock();
        let current = proc
            .ipc
            .pending_call
            .expect("IPC call missing current request");
        if let Some(result) = proc.ipc.call_result.take() {
            proc.ipc.finish_call(current.destination, current.id);
            return Ok(result);
        }
        if signals::has_interrupting_pending(proc) {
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

// Send user work without waiting, reserving completion storage before publishing it.
pub fn send(proc: &mut Process, destination: usize, message: Message) -> Result<usize, Errno> {
    let mut kernel = KERNEL.get().unwrap().lock();
    if signals::has_interrupting_pending(proc) {
        return Err(Errno::EINTR);
    }
    let id = next_request_id(&mut kernel.ipc_req_id)?;
    proc.ipc.outbox.push(destination, id)?;
    if let Err(error) = enqueue(&mut kernel, proc, destination, id, message) {
        proc.ipc.outbox.remove(id);
        return Err(error);
    }
    Ok(id)
}
