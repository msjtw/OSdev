//! Server-side event delivery, payload access, and replies.

use serverlib::abi::{CUSTOM_OPERATION_BIT, KERNEL_SENDER_ID, Message};

use crate::{
    KERNEL,
    errno::Errno,
    kernel::{
        Kernel,
        syscall::{SYS_READ, SYS_WRITE},
    },
    process::{Process, signals},
    virtmemory::{copy_between, copy_in_cont, copy_in_slice, copy_out, copy_out_cont},
};

use super::super::state::{RequestKey, RequestState};
use super::{channel, current_request, find_process, sleep};

// Resolve current session membership through a live delivered application request.
pub fn caller_session(
    kernel: &mut Kernel,
    server: &Process,
    id: usize,
) -> Result<Option<usize>, Errno> {
    let sender = current_request(kernel, server, id)?.message.sender;
    if sender == KERNEL_SENDER_ID {
        return Err(Errno::EINVAL);
    }
    if server.pid == Some(sender) {
        return Ok(server.sid);
    }
    Ok(find_process(&mut kernel.process_table, sender)
        .ok_or(Errno::ESRCH)?
        .sid)
}

// Wait for a request or completion without consuming it on interruption or copy failure.
pub fn receive(proc: &mut Process, event_out: usize) -> Result<(), Errno> {
    loop {
        let kernel = KERNEL.get().unwrap().lock();
        if signals::has_interrupting_pending(proc) {
            return Err(Errno::EINTR);
        }
        if let Some(event) = proc.ipc.get_pending_event() {
            copy_out(&mut proc.pagetable, event_out, event).map_err(|_| Errno::EFAULT)?;
            proc.ipc.mark_event_delivered(event);
            return Ok(());
        }
        sleep(proc, kernel);
    }
}

// Validate bounds independently of whether the payload is kernel- or user-owned.
fn check_payload_range(message: Message, offset: usize, length: usize) -> Result<(), Errno> {
    let end = offset.checked_add(length).ok_or(Errno::EINVAL)?;
    if end > message.args[2] {
        return Err(Errno::EINVAL);
    }
    Ok(())
}

// Copy a live request's source bytes into the receiving process's buffer.
pub fn read_payload(
    proc: &mut Process,
    id: usize,
    offset: usize,
    destination: usize,
    length: usize,
) -> Result<usize, Errno> {
    let mut kernel = KERNEL.get().unwrap().lock();
    let message = current_request(&mut kernel, proc, id)?.message;
    if message.operation != SYS_WRITE && message.operation & CUSTOM_OPERATION_BIT == 0 {
        return Err(Errno::EINVAL);
    }
    check_payload_range(message, offset, length)?;
    if message.sender == KERNEL_SENDER_ID {
        let request = proc.ipc.inbox.get(id).unwrap();
        let data = request.kernel_data.as_ref().ok_or(Errno::EINVAL)?;
        let bytes = data.get(offset..offset + length).ok_or(Errno::EINVAL)?;
        copy_out_cont(&mut proc.pagetable, destination, bytes).map_err(|_| Errno::EFAULT)?;
    } else if proc.pid == Some(message.sender) {
        let source = message.args[1].checked_add(offset).ok_or(Errno::EFAULT)?;
        let bytes =
            copy_in_cont::<u8>(&mut proc.pagetable, source, length).map_err(|_| Errno::EFAULT)?;
        copy_out_cont(&mut proc.pagetable, destination, &bytes).map_err(|_| Errno::EFAULT)?;
    } else {
        let source = message.args[1].checked_add(offset).ok_or(Errno::EFAULT)?;
        let caller = find_process(&mut kernel.process_table, message.sender).ok_or(Errno::ESRCH)?;
        copy_between(
            &mut caller.pagetable,
            source,
            &mut proc.pagetable,
            destination,
            length,
        )
        .map_err(|_| Errno::EFAULT)?;
    }
    Ok(length)
}

// Copy optional reply bytes and complete a live request, silently ignoring stale replies.
pub fn reply(
    proc: &mut Process,
    id: usize,
    result: usize,
    source: usize,
    length: usize,
) -> Result<(), Errno> {
    let mut kernel = KERNEL.get().unwrap().lock();
    let Some(request) = proc.ipc.inbox.get(id) else {
        // stale reply
        return Ok(());
    };
    if matches!(request.state, RequestState::Completed { .. }) {
        return Ok(());
    }
    if request.state != RequestState::Delivered {
        return Err(Errno::EINVAL);
    }
    let message = match current_request(&mut kernel, proc, id) {
        Ok(request) => request.message,
        Err(_) => {
            proc.ipc.inbox.remove(id);
            return Ok(());
        }
    };
    if length != 0 {
        if (result as isize) < 0
            || (message.operation != SYS_READ && message.operation & CUSTOM_OPERATION_BIT == 0)
        {
            return Err(Errno::EINVAL);
        }
        check_payload_range(message, 0, length)?;
        if message.sender == KERNEL_SENDER_ID {
            let request = proc.ipc.inbox.get_mut(id).unwrap();
            let data = request.kernel_data.as_mut().ok_or(Errno::EINVAL)?;
            let bytes = data.get_mut(..length).ok_or(Errno::EINVAL)?;
            copy_in_slice(&mut proc.pagetable, source, bytes).map_err(|_| Errno::EFAULT)?;
        } else if proc.pid == Some(message.sender) {
            let bytes = copy_in_cont::<u8>(&mut proc.pagetable, source, length)
                .map_err(|_| Errno::EFAULT)?;
            copy_out_cont(&mut proc.pagetable, message.args[1], &bytes)
                .map_err(|_| Errno::EFAULT)?;
        } else {
            let caller =
                find_process(&mut kernel.process_table, message.sender).ok_or(Errno::ESRCH)?;
            copy_between(
                &mut proc.pagetable,
                source,
                &mut caller.pagetable,
                message.args[1],
                length,
            )
            .map_err(|_| Errno::EFAULT)?;
        }
    }
    if message.sender == KERNEL_SENDER_ID {
        let request = proc.ipc.inbox.get_mut(id).unwrap();
        request.state = RequestState::Completed {
            result,
            reply_length: length,
        };
        let destination = proc.pid.ok_or(Errno::ESRCH)?;
        for caller in &mut kernel.process_table {
            if caller.ipc.pending_call().map(|call| call.key)
                == Some(RequestKey { destination, id })
            {
                caller.wakeup_on(Some(channel(caller)));
            }
        }
        return Ok(());
    }

    let destination = proc.pid.ok_or(Errno::ESRCH)?;
    if message.sender == destination {
        proc.ipc
            .complete_outgoing(RequestKey { destination, id }, result);
    } else if let Some(caller) = find_process(&mut kernel.process_table, message.sender) {
        if caller
            .ipc
            .complete_outgoing(RequestKey { destination, id }, result)
        {
            caller.wakeup_on(Some(channel(caller)));
        }
    }
    proc.ipc.inbox.remove(id);
    Ok(())
}
