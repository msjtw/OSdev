// Outgoing IPC requests
// user in this case is the sender, a server can be a user is some cases
// like tty is server for vfs and user for uart

use serverlib::abi::Message;

use crate::{
    KERNEL,
    errno::Errno,
    kernel::Kernel,
    process::{Process, signals},
};

use super::super::state::next_request_id;
use super::{channel, find_process, remove_destination_request, sleep};

// Cancel the current blocking call and revoke its destination request.
// Also used by kernel-originated calls running on behalf of a process.
pub fn cancel_call(kernel: &mut Kernel, proc: &mut Process) {
    let Some(call) = proc.ipc.pending_call() else {
        return;
    };
    let current = call.key;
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
        proc.ipc.inbox.enqueue(id, sender, message, None)
    } else {
        if let Some(server) = find_process(&mut kernel.process_table, destination) {
            server.ipc.inbox.enqueue(id, sender, message, None)?;
            server.wakeup_on(Some(channel(server)));
        }
        Ok(())
    }
}

// Send a user request and wait interruptibly for its raw reply result.
pub fn call(proc: &mut Process, destination: usize, message: Message) -> Result<usize, Errno> {
    {
        let mut kernel = KERNEL.get().unwrap().lock();
        if proc.ipc.pending_call().is_some() {
            return Err(Errno::EAGAIN);
        }
        if signals::has_interrupting_pending(proc) {
            return Err(Errno::EINTR);
        }
        let id = next_request_id(&mut kernel.ipc_req_id)?;
        enqueue(&mut kernel, proc, destination, id, message)?;
        proc.ipc.start_call(destination, id)?;
    }

    loop {
        let mut kernel = KERNEL.get().unwrap().lock();
        let call = proc
            .ipc
            .pending_call()
            .copied()
            .expect("IPC call missing current request");
        if let Some(result) = call.completion {
            proc.ipc.finish_call(call.key.destination, call.key.id);
            return Ok(result);
        }
        if signals::has_interrupting_pending(proc) {
            cancel_call(&mut kernel, proc);
            return Err(Errno::EINTR);
        }

        sleep(proc, kernel);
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
