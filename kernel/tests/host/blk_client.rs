//! Exercise the production client with a host-only scripted transport.
extern crate alloc;
extern crate self as serverlib;
#[path = "../../../serverlib/src/abi.rs"]
pub mod abi;
#[path = "../../../serverlib/src/error.rs"]
pub mod error;
pub use error::{Error, Result};
#[path = "../../../serverlib/src/blk.rs"]
pub mod blk;
#[path = "../../src/errno.rs"]
mod errno;
#[path = "../../src/servers/blk/client.rs"]
mod client;
#[path = "../../src/ipc/state.rs"]
mod ipc_state;
#[path = "../../src/structures.rs"]
mod structures;

use std::{alloc::{GlobalAlloc, Layout, System}, cell::Cell};
thread_local! { static FAIL: Cell<bool> = const { Cell::new(false) }; }
struct Allocator;
unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if FAIL.try_with(|flag| flag.get()).unwrap_or(false) {
            std::ptr::null_mut()
        } else {
            unsafe { System.alloc(layout) }
        }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) }
    }
}
#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

#[test]
fn client_allocation_failure_never_publishes_work_or_changes_output() {
    let client = open(512, 10).unwrap();
    let mut output = [7; 512];
    FAIL.with(|flag| flag.set(true));
    let info = client::Client::open(&mut process::Process, 19);
    let read = client.read(&mut process::Process, 0, &mut output);
    let write = client.write(&mut process::Process, 0, &[9; 512]);
    FAIL.with(|flag| flag.set(false));
    assert!(matches!(info, Err(errno::Errno::ENOMEM)));
    assert!(matches!(read, Err(errno::Errno::ENOMEM)));
    assert!(matches!(write, Err(errno::Errno::ENOMEM)));
    assert_eq!(output, [7; 512]);
    // No scripted IPC was installed: any publication above would panic.
    ipc::expect(blk::READ_BLOCK, [0, 0, 512, 0, 0, 0],
        (512, Some(vec![9; 512]), 512));
    client.read(&mut process::Process, 0, &mut output).unwrap();
    assert_eq!(output, [9; 512]);
}

#[test]
fn owned_requests_can_be_revoked_in_every_delivery_state() {
    for state in [ipc_state::RequestState::Queued, ipc_state::RequestState::Delivered,
        ipc_state::RequestState::Completed { result: 512, reply_length: 512 }] {
        let mut inbox = ipc_state::Inbox::default();
        let mut caller = ipc_state::IpcState::default();
        let mut ids = structures::Counter::new();
        let id = ipc_state::next_request_id(&mut ids).unwrap();
        inbox.enqueue(id, abi::KERNEL_SENDER_ID,
            abi::Message::default(), Some(vec![7; 512])).unwrap();
        caller.start_call(19, id).unwrap();
        let request = inbox.get_mut(id).unwrap();
        request.state = state;
        // Same production storage operations used by cancel_call: revoke the
        // destination entry before clearing the caller's pending-call identity.
        let revoked = inbox.remove(id).unwrap();
        assert!(caller.finish_call(19, id));
        assert_eq!(revoked.kernel_data.unwrap(), vec![7; 512]);
        assert!(inbox.get(id).is_none());
        assert!(inbox.get_mut(id).is_none()); // stale payload/reply lookup
        assert!(caller.pending_call().is_none());
        assert!(!caller.finish_call(19, id));
    }
}

mod process {
    pub struct Process;
}

mod ipc {
    use crate::{abi::Message, errno::Errno, process::Process};
    use std::{cell::RefCell, collections::VecDeque};

    type Reply = (usize, Option<Vec<u8>>, usize);

    thread_local! {
        static NEXT: RefCell<VecDeque<(usize, [usize; 6], Reply)>> = const { RefCell::new(VecDeque::new()) };
    }

    pub fn expect(operation: usize, args: [usize; 6], reply: Reply) {
        NEXT.with(|next| next.borrow_mut().push_back((operation, args, reply)));
    }

    pub mod transport {
        pub mod kernel_sender {
            use super::super::NEXT;
            use crate::{abi::Message, errno::Errno, process::Process};

            pub struct KernelReply {
                pub result: usize,
                pub data: Option<Vec<u8>>,
                pub reply_length: usize,
            }

            pub fn call(
                _: &mut Process, pid: usize, message: Message, _: Option<Vec<u8>>,
            ) -> Result<KernelReply, Errno> {
                assert_eq!(pid, 19);
                NEXT.with(|next| {
                    let (operation, args, reply) = next.borrow_mut().pop_front().expect("unexpected IPC");
                    assert_eq!(message.operation, operation);
                    assert_eq!(message.args, args);
                    Ok(KernelReply {
                        result: reply.0,
                        data: reply.1,
                        reply_length: reply.2,
                    })
                })
            }
        }
    }
}

fn open(size: u32, count: u64) -> Result<client::Client> {
    ipc::expect(blk::INFO, [0, 0, 16, 0, 0, 0],
        (0, Some(blk::Geometry { block_size: size, block_count: count }.to_bytes().to_vec()), 16));
    if size == 512 && count != 0 && count.checked_mul(512).is_some() {
        ipc::expect(blk::CAPABILITIES, [0; 6], (1, None, 0));
    }
    client::Client::open(&mut process::Process, 19).map_err(|_| Error::EIO)
}

#[test]
fn geometry_and_short_info_are_rejected() {
    assert!(open(0, 10).is_err());
    assert!(open(513, 10).is_err());
    assert!(open(512, 0).is_err());
    assert!(open(512, u64::MAX).is_err());
    ipc::expect(blk::INFO, [0, 0, 16, 0, 0, 0],
        (0, Some(blk::Geometry { block_size: 512, block_count: 10 }.to_bytes().to_vec()), 8));
    assert!(client::Client::open(&mut process::Process, 19).is_err());
}

#[test]
fn high_indices_and_short_reads_preserve_output() {
    let client = open(512, (1u64 << 32) + 10).unwrap();
    assert_eq!(client.geometry().block_size, 512);
    let mut output = [7; 512];
    ipc::expect(blk::READ_BLOCK, [3, 0, 512, 1, 0, 0],
        (512, Some(vec![9; 512]), 511));
    assert!(client.read(&mut process::Process, (1u64 << 32) + 3, &mut output).is_err());
    assert_eq!(output, [7; 512]);
    ipc::expect(blk::READ_BLOCK, [3, 0, 512, 1, 0, 0],
        (512, Some(vec![9; 512]), 512));
    client.read(&mut process::Process, (1u64 << 32) + 3, &mut output).unwrap();
    assert_eq!(output, [9; 512]);
    assert!(client.read(&mut process::Process, u64::MAX, &mut output).is_err());
    assert!(client.read(&mut process::Process, 0, &mut [0; 511]).is_err());
}

#[test]
fn write_flush_results_and_server_errors() {
    let client = open(512, 10).unwrap();
    ipc::expect(blk::WRITE_BLOCK, [2, 0, 512, 0, 0, 0],
        (512, Some(vec![0; 512]), 0));
    client.write(&mut process::Process, 2, &[1; 512]).unwrap();
    ipc::expect(blk::WRITE_BLOCK, [2, 0, 512, 0, 0, 0],
        (511, Some(vec![0; 512]), 0));
    assert!(client.write(&mut process::Process, 2, &[1; 512]).is_err());
    ipc::expect(blk::FLUSH, [0; 6], (0, None, 0));
    client.flush(&mut process::Process).unwrap();
    ipc::expect(blk::FLUSH, [0; 6], (Error::EFAULT.into_raw(), None, 0));
    assert!(matches!(client.flush(&mut process::Process), Err(errno::Errno::EFAULT)));
    ipc::expect(blk::FLUSH, [0; 6], (0, Some(vec![]), 0));
    assert!(client.flush(&mut process::Process).is_err());
}

#[test]
fn capability_must_be_affirmative_and_payload_free() {
    for reply in [(0, None, 0), (Error::ENOSYS.into_raw(), None, 0), (3, None, 0),
                  (1, Some(vec![]), 0), (1, None, 1)] {
        ipc::expect(blk::INFO, [0, 0, 16, 0, 0, 0],
            (0, Some(blk::Geometry { block_size: 512, block_count: 10 }.to_bytes().to_vec()), 16));
        ipc::expect(blk::CAPABILITIES, [0; 6], reply);
        let client = client::Client::open(&mut process::Process, 19).unwrap();
        assert!(!client.writable());
        assert!(matches!(client.write(&mut process::Process, 0, &[0; 512]), Err(errno::Errno::EROFS)));
    }
}
