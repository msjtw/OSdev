use crate::{errno::Errno, ipc, process::Process, virtmemory::copy_in};
use serverlib::abi::Message;

pub fn sys_ipc_cancel(proc: &mut Process) {
    let mut kernel = crate::KERNEL.get().unwrap().lock();
    let id = proc.trapframe.a0;
    proc.trapframe.a0 = match ipc::transport::sender::cancel(&mut kernel, proc, id) {
        Ok(()) => 0,
        Err(error) => error.into(),
    };
}

pub fn sys_ipc_send(proc: &mut Process) {
    let destination = proc.trapframe.a0;
    let message =
        copy_in::<Message>(&mut proc.pagetable, proc.trapframe.a1).map_err(|_| Errno::EFAULT);
    let result = message.and_then(|message| ipc::transport::sender::send(proc, destination, message));
    proc.trapframe.a0 = match result {
        Ok(id) => id,
        Err(error) => error.into(),
    };
}

pub fn sys_ipc_receive(proc: &mut Process) {
    proc.trapframe.a0 = match ipc::transport::recipient::receive(proc, proc.trapframe.a0) {
        Ok(()) => 0,
        Err(error) => error.into(),
    };
}

pub fn sys_ipc_call(proc: &mut Process) {
    let destination = proc.trapframe.a0;
    let message =
        copy_in::<Message>(&mut proc.pagetable, proc.trapframe.a1).map_err(|_| Errno::EFAULT);
    let result = message.and_then(|message| ipc::transport::sender::call(proc, destination, message));
    proc.trapframe.a0 = match result {
        Ok(result) => result,
        Err(error) => error.into(),
    };
}

pub fn sys_ipc_read_payload(proc: &mut Process) {
    proc.trapframe.a0 = match ipc::transport::recipient::read_payload(
        proc,
        proc.trapframe.a0,
        proc.trapframe.a1,
        proc.trapframe.a2,
        proc.trapframe.a3,
    ) {
        Ok(length) => length,
        Err(error) => error.into(),
    };
}

pub fn sys_ipc_reply(proc: &mut Process) {
    proc.trapframe.a0 = match ipc::transport::recipient::reply(
        proc,
        proc.trapframe.a0,
        proc.trapframe.a1,
        proc.trapframe.a2,
        proc.trapframe.a3,
    ) {
        Ok(()) => 0,
        Err(error) => error.into(),
    };
}
