pub const CUSTOM_SYSCALL_BIT: usize = 1usize << (usize::BITS - 1);
pub const CUSTOM_OPERATION_BIT: usize = 1usize << (usize::BITS - 1);

// send a request and wait for its completion
pub const SYS_IPC_CALL: usize = CUSTOM_SYSCALL_BIT | 1;
// CUSTOM_SYSCALL_BIT | 2 is retired (former request-only receive).
// copy payload bytes from an inbound request
pub const SYS_IPC_READ_PAYLOAD: usize = CUSTOM_SYSCALL_BIT | 3;
// complete an inbound request, optionally with payload bytes
pub const SYS_IPC_REPLY: usize = CUSTOM_SYSCALL_BIT | 4;
// send an asynchronous request; receive later returns its completion event
pub const SYS_IPC_SEND: usize = CUSTOM_SYSCALL_BIT | 5;
// receive an inbound request or an asynchronous completion
pub const SYS_IPC_RECEIVE: usize = CUSTOM_SYSCALL_BIT | 6;
// cancel an outstanding outgoing operation
pub const SYS_IPC_CANCEL: usize = CUSTOM_SYSCALL_BIT | 7;

pub const SYS_TTY_CALLER_SESSION: usize = CUSTOM_SYSCALL_BIT | 0x100;
pub const SYS_TTY_VALIDATE_FOREGROUND: usize = CUSTOM_SYSCALL_BIT | 0x101;
pub const SYS_TTY_SIGNAL_GROUP: usize = CUSTOM_SYSCALL_BIT | 0x102;
pub const SYS_TTY_PUBLISH_READINESS: usize = CUSTOM_SYSCALL_BIT | 0x103;

pub const IPC_EVENT_REQUEST: usize = 0;
pub const IPC_EVENT_COMPLETION: usize = 1;

pub const SYS_READ: usize = 63;
pub const SYS_WRITE: usize = 64;
pub const SYS_EXIT: usize = 93;

pub const KERNEL_SENDER_ID: usize = 0;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IpcEvent {
    pub kind: usize,
    pub id: usize,
    pub result: usize,
    pub message: Message,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Message {
    pub sender: usize,
    pub operation: usize,
    pub args: [usize; 6],
}
