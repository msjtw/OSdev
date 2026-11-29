pub(crate) mod state;

use crate::{
    KERNEL,
    ipc,
    process::ProcState,
};
use serverlib::{abi::Message, blk::POLL};

static TIMER: state::TimerState = state::TimerState::new();

/// Mark work without allocation/locks/IPC; only logical ticks advance flush time.
pub fn request_poll_due(logical_tick: bool) {
    if logical_tick {
        TIMER.tick();
    } else {
        TIMER.poll();
    }
}

/// Deliver coalesced notifications and collect acknowledgements from the
/// scheduler, independently of UART polling.
pub fn service() {
    let mut kernel = KERNEL.get().unwrap().lock();
    if let Some(due) = TIMER.take() {
        kernel.blk_poll.tick(due);
    }
    let Some(pid) = kernel.blk_poll.destination() else {
        return;
    };
    let alive = kernel.process_table.iter().any(|proc| {
        proc.pid == Some(pid) && !matches!(proc.state, ProcState::Unused | ProcState::Zombie)
    });
    if !alive {
        if let Some(id) = kernel.blk_poll.disable() {
            if let Some(proc) = kernel
                .process_table
                .iter_mut()
                .find(|proc| proc.pid == Some(pid))
            {
                proc.ipc.inbox.remove(id);
            }
        }
        return;
    }
    if let Some(id) = kernel.blk_poll.outstanding() {
        if let Some(reply) = ipc::transport::kernel::take_reply(&mut kernel, pid, id) {
            // Acknowledgement permits another poll even if DMA is still busy.
            kernel.blk_poll.acknowledge(id);
            if reply.result != 0 {
                kernel.blk_poll.disable();
                crate::log::error!("BLK poll acknowledgement failed: {:#x}", reply.result);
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
        if let Ok(Some(id)) = ipc::transport::kernel::send(&mut kernel, destination, message, None) {
            kernel.blk_poll.sent(id);
        }
    }
}
