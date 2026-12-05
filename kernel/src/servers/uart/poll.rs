pub mod state;

use super::super::poll;
use crate::KERNEL;
use core::sync::atomic::{AtomicBool, Ordering};
use serverlib::{abi::Message, uart::POLL};

static POLL_PENDING: AtomicBool = AtomicBool::new(false);

/// Mark UART work from interrupt context without allocating, locking or doing IPC.
pub fn request_poll() {
    POLL_PENDING.store(true, Ordering::Relaxed);
}

/// Deliver coalesced polling requests and collect replies from scheduler context.
pub fn service() {
    let mut kernel = KERNEL.get().unwrap().lock();
    if POLL_PENDING.swap(false, Ordering::Relaxed) {
        kernel.uart_poll.tick();
    }
    let Some(pid) = kernel.uart_poll.destination() else {
        return;
    };
    let outstanding = kernel.uart_poll.outstanding();
    match poll::check_last(&mut kernel, pid, outstanding) {
        poll::Status::Waiting => {}
        poll::Status::Dead => {
            kernel.uart_poll.disable();
            return;
        }
        poll::Status::Acknowledged { id, result } => {
            kernel.uart_poll.acknowledge(id);
            if result != 0 {
                kernel.uart_poll.disable();
                crate::log::error!("UART poll acknowledgement failed: {:#x}", result);
                return;
            }
        }
    }
    if let Some(destination) = kernel.uart_poll.ready() {
        let message = Message {
            operation: POLL,
            ..Message::default()
        };
        // Failure leaves state.pending set for another scheduler iteration.
        if let Some(id) = poll::send(&mut kernel, destination, message) {
            kernel.uart_poll.sent(id);
        }
    }
}
