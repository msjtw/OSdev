pub mod kernel;
pub mod server;
pub mod user;

use serverlib::abi::KERNEL_SENDER_ID;

use crate::{
    errno::Errno,
    kernel::Kernel,
    process::{ProcState, Process},
};

use super::state::{CurrentReq, Request, RequestState};

// Find a process by PID, excluding unused slots and zombies.
pub(super) fn find_process(table: &mut [Process], pid: usize) -> Option<&mut Process> {
    table.iter_mut().find(|proc| {
        proc.pid == Some(pid) && !matches!(proc.state, ProcState::Unused | ProcState::Zombie)
    })
}

// Identify the stable sleep channel used for this process's IPC events.
pub(super) fn channel(proc: &Process) -> usize {
    &proc.ipc as *const super::state::IpcState as usize
}

// Remove a destination entry, including one retained in a zombie's inbox.
pub(super) fn remove_destination_request(
    kernel: &mut Kernel,
    proc: &mut Process,
    current: CurrentReq,
) {
    if proc.pid == Some(current.destination) {
        proc.ipc.inbox.remove(current.id);
    } else if let Some(server) = kernel
        .process_table
        .iter_mut()
        .find(|candidate| candidate.pid == Some(current.destination))
    {
        server.ipc.inbox.remove(current.id);
    }
}

// Validate that a delivered request still has a live caller operation.
pub(super) fn current_request<'a>(
    kernel: &mut Kernel,
    server: &'a Process,
    id: usize,
) -> Result<&'a Request, Errno> {
    let request = server.ipc.inbox.get(id).ok_or(Errno::ESRCH)?;
    if request.state != RequestState::Delivered {
        return Err(Errno::ESRCH);
    }
    if request.message.sender != KERNEL_SENDER_ID {
        let destination = server.pid.ok_or(Errno::ESRCH)?;
        let is_active =
            |caller: &Process| caller.ipc.outgoing_active(CurrentReq { destination, id });
        let active = if request.message.sender == destination {
            is_active(server)
        } else {
            find_process(&mut kernel.process_table, request.message.sender)
                .is_some_and(|p| is_active(p))
        };
        if !active {
            return Err(Errno::ESRCH);
        }
    }
    Ok(request)
}
