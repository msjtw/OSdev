pub mod state;

use super::super::poll;
use crate::KERNEL;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use serverlib::{abi::Message, uart::POLL};

const POLL_INTERVAL_TICKS: usize = 100;
static POLL_PHASE: AtomicUsize = AtomicUsize::new(0);
static POLL_PENDING: AtomicBool = AtomicBool::new(false);

pub fn tick() {
    let phase = POLL_PHASE
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |phase| {
            Some((phase + 1) % POLL_INTERVAL_TICKS)
        })
        .unwrap();
    if phase == 0 {
        POLL_PENDING.store(true, Ordering::Relaxed);
    }
}

pub fn service() {
    let mut kernel = KERNEL.get().unwrap().lock();
    if POLL_PENDING.swap(false, Ordering::Relaxed) {
        kernel.uart_poll.tick(); // deliver poll request to state
    }
    let Some(pid) = kernel.uart_poll.uart_pid() else {
        return;
    };

    let outstanding = kernel.uart_poll.outstanding_poll_id();
    match poll::check_last(&mut kernel, pid, outstanding) {
        poll::Status::Waiting => {}
        poll::Status::Dead => {
            kernel.uart_poll.disable();
            return;
        }
        poll::Status::Acknowledged { id, result } => {
            kernel.uart_poll.mark_replied(id);
            if result != 0 {
                kernel.uart_poll.disable();
                crate::log::error!("UART poll acknowledgement failed: {:#x}", result);
                return;
            }
        }
    }

    if let Some(destination) = kernel.uart_poll.ready() {
        // if there is new poll request to send
        let message = Message {
            operation: POLL,
            ..Message::default()
        };
        // Failure leaves state.pending set for another scheduler iteration.
        if let Some(id) = poll::send(&mut kernel, destination, message) {
            kernel.uart_poll.mark_sent(id);
        }
    }
}
