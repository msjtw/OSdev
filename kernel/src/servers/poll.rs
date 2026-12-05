use crate::{ipc::transport::kernel, kernel::Kernel, process::ProcState};
use serverlib::abi::Message;

pub(super) enum Status {
    Waiting,
    Dead,
    Acknowledged { id: usize, result: usize },
}

pub(super) fn check_last(
    kernel: &mut Kernel,
    server_pid: usize,
    outstanding_poll_id: Option<usize>,
) -> Status {
    let server = kernel
        .process_table
        .iter_mut()
        .find(|proc| proc.pid == Some(server_pid));
    match server {
        Some(proc) if matches!(proc.state, ProcState::Unused | ProcState::Zombie) => {
            if let Some(id) = outstanding_poll_id {
                proc.ipc.inbox.remove(id);
            }
            return Status::Dead;
        }
        None => return Status::Dead,
        Some(_) => {}
    }

    if let Some(id) = outstanding_poll_id {
        if let Some(reply) = kernel::take_reply(kernel, server_pid, id) {
            return Status::Acknowledged {
                id,
                result: reply.result,
            };
        }
    }
    Status::Waiting
}

// enqueue next poll message
pub(super) fn send(kernel: &mut Kernel, destination: usize, message: Message) -> Option<usize> {
    kernel::send(kernel, destination, message, None)
        .ok()
        .flatten()
}
