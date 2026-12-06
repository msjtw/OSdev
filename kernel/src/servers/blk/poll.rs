pub mod state;

use super::super::poll;
use crate::KERNEL;
use serverlib::{abi::Message, blk::POLL};

static TIMER: state::TimerState = state::TimerState::new();

pub fn tick() {
    TIMER.tick();
}

pub fn service() {
    let mut kernel = KERNEL.get().unwrap().lock();
    if let Some(due) = TIMER.take() {
        kernel.blk_poll.tick(due);
    }
    let Some(pid) = kernel.blk_poll.blk_pid() else {
        return;
    };
    let outstanding = kernel.blk_poll.outstanding_poll_id();
    match poll::check_last(&mut kernel, pid, outstanding) {
        poll::Status::Waiting => {}
        poll::Status::Dead => {
            kernel.blk_poll.disable();
            return;
        }
        poll::Status::Acknowledged { id, result } => {
            kernel.blk_poll.mark_replied(id);
            if result != 0 {
                kernel.blk_poll.disable();
                crate::log::error!("BLK poll acknowledgement failed: {:#x}", result);
                return;
            }
        }
    }
    if let Some((destination, due)) = kernel.blk_poll.ready() {
        let message = Message {
            operation: POLL,
            args: [due as usize, 0, 0, 0, 0, 0],
            ..Message::default()
        };
        // Failure retains both pending work and its flush deadline.
        if let Some(id) = poll::send(&mut kernel, destination, message) {
            kernel.blk_poll.mark_sent(id);
        }
    }
}
