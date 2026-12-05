//! External tests of production timer/poll state and actual IPC inbox storage.
extern crate alloc;
extern crate self as serverlib;

#[path = "../../../serverlib/src/abi.rs"]
pub mod abi;
#[path = "../../src/errno.rs"]
mod errno;
#[path = "../../src/ipc/state.rs"]
mod ipc;
#[path = "../../src/servers/blk/poll/state.rs"]
mod poll;
#[path = "../../src/structures.rs"]
mod structures;
#[path = "../../src/servers/uart/poll/state.rs"]
mod uart;

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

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
fn fast_polls_do_not_advance_the_writeback_clock() {
    let timer = poll::TimerState::new();
    timer.tick();
    assert_eq!(timer.take(), Some(true));
    for i in 1..=10 {
        for _ in 0..99 {
            timer.poll();
            assert_eq!(timer.take(), Some(false));
        }
        timer.tick();
        assert_eq!(timer.take(), Some(i == 10));
    }
}

#[test]
fn unconfigured_destination_never_sends_and_configuration_clears_old_work() {
    let mut poll = poll::PollState::default();
    assert_eq!(poll.destination(), None);
    for _ in 0..100 {
        poll.tick(true);
    }
    assert_eq!(poll.ready(), None);
    assert_eq!(poll.outstanding(), None);
    poll.configure(19);
    assert_eq!(poll.destination(), Some(19));
    assert_eq!(poll.ready(), None);
    poll.tick(false);
    assert_eq!(poll.ready(), Some((19, false)));
}

#[test]
fn ticks_and_due_coalesce_while_a_request_is_outstanding() {
    let mut poll = poll::PollState::default();
    poll.configure(19);
    poll.tick(false);
    poll.sent(101);
    for _ in 0..100 {
        poll.tick(false);
    }
    poll.tick(true);
    poll.tick(false);
    assert_eq!(poll.outstanding(), Some(101));
    assert_eq!(poll.ready(), None);
    poll.acknowledge(101);
    assert_eq!(poll.ready(), Some((19, true)));
    poll.sent(102);
    poll.acknowledge(102);
    assert_eq!(poll.ready(), None);
    poll.tick(false);
    assert_eq!(poll.ready(), Some((19, false)));
}

#[test]
fn timer_cadence_matches_legacy_first_tick_and_every_ten_ticks() {
    let timer = poll::TimerState::new();
    assert_eq!(poll::PERIODIC_FLUSH_TICKS, 10);
    assert_eq!(timer.take(), None);
    for i in 0..1000 {
        timer.tick();
        assert_eq!(timer.take(), Some(i % 10 == 0));
        assert_eq!(timer.take(), None);
    }
}

#[test]
fn timer_collection_retains_due_and_ticks_after_a_handoff() {
    let timer = poll::TimerState::new();
    timer.tick();
    assert_eq!(timer.take(), Some(true));
    // An interrupt after a collection must remain for the next collection.
    timer.tick();
    assert_eq!(timer.take(), Some(false));
    // One due tick remains sticky through a long coalesced burst.
    for _ in 0..99 {
        timer.tick();
    }
    assert_eq!(timer.take(), Some(true));
    assert_eq!(timer.take(), None);
    timer.tick();
    assert_eq!(timer.take(), Some(false));
}

#[test]
fn flush_cadence_does_not_count_delivered_or_acknowledged_polls() {
    let timer = poll::TimerState::new();
    let mut poll = poll::PollState::default();
    poll.configure(19);
    timer.tick();
    poll.tick(timer.take().unwrap());
    poll.sent(101);
    // The first notification is unacknowledged for 99 real timer ticks.
    for _ in 0..99 {
        timer.tick();
    }
    poll.tick(timer.take().unwrap());
    assert_eq!(poll.ready(), None);
    poll.acknowledge(101);
    assert_eq!(poll.ready(), Some((19, true)));
    poll.sent(102);
    poll.acknowledge(102);
    // Real tick 101 is due, even though only two POLLs were delivered.
    timer.tick();
    poll.tick(timer.take().unwrap());
    assert_eq!(poll.ready(), Some((19, true)));
}

#[test]
fn inbox_allocation_failure_retries_with_due_without_another_tick() {
    let mut poll = poll::PollState::default();
    let mut inbox = ipc::IpcState::default();
    let mut ids = structures::Counter::new();
    poll.configure(19);
    poll.tick(true);
    let failed_id = ipc::next_request_id(&mut ids).unwrap();
    FAIL.with(|flag| flag.set(true));
    let result = inbox.inbox.enqueue(
        failed_id,
        abi::KERNEL_SENDER_ID,
        abi::Message::default(),
        None,
    );
    FAIL.with(|flag| flag.set(false));
    assert!(matches!(result, Err(errno::Errno::ENOMEM)));
    assert_eq!(poll.outstanding(), None);
    assert_eq!(poll.ready(), Some((19, true)));
    assert!(inbox.get_pending_event().is_none());
    poll.tick(false);
    assert_eq!(poll.ready(), Some((19, true)));
    let id = ipc::next_request_id(&mut ids).unwrap();
    inbox.inbox
        .enqueue(
            id,
            abi::KERNEL_SENDER_ID,
            abi::Message::default(),
            None,
        )
        .unwrap();
    poll.sent(id);
    assert_eq!(poll.outstanding(), Some(id));
    assert_eq!(poll.ready(), None);
}

#[test]
fn collecting_acknowledgements_does_not_accumulate_inbox_entries() {
    let mut poll = poll::PollState::default();
    let mut inbox = ipc::IpcState::default();
    let mut ids = structures::Counter::new();
    poll.configure(19);
    for _ in 0..1000 {
        poll.tick(false);
        let id = ipc::next_request_id(&mut ids).unwrap();
        inbox.inbox
            .enqueue(
                id,
                abi::KERNEL_SENDER_ID,
                abi::Message::default(),
                None,
            )
            .unwrap();
        poll.sent(id);
        assert_eq!(deliver_event(&mut inbox), Some(id));
        let request = inbox.inbox.get_mut(id).unwrap();
        request.state = ipc::RequestState::Completed { result: 0, reply_length: 0 };
        let reply = inbox.inbox.remove(id).unwrap();
        assert_eq!(reply.state, ipc::RequestState::Completed { result: 0, reply_length: 0 });
        poll.acknowledge(id);
        assert!(inbox.inbox.get(id).is_none());
        assert!(inbox.get_pending_event().is_none());
        assert_eq!(poll.outstanding(), None);
        assert_eq!(poll.ready(), None);
    }
}

#[test]
fn disabling_dead_peer_revokes_queued_delivered_or_completed_notification() {
    for state in [
        ipc::RequestState::Queued,
        ipc::RequestState::Delivered,
        ipc::RequestState::Completed { result: 0, reply_length: 0 },
    ] {
        let mut poll = poll::PollState::default();
        let mut inbox = ipc::IpcState::default();
        let mut ids = structures::Counter::new();
        poll.configure(19);
        poll.tick(false);
        let id = ipc::next_request_id(&mut ids).unwrap();
        inbox.inbox
            .enqueue(
                id,
                abi::KERNEL_SENDER_ID,
                abi::Message::default(),
                None,
            )
            .unwrap();
        poll.sent(id);
        inbox.inbox.get_mut(id).unwrap().state = state;
        poll.tick(true);
        let revoked = poll.disable().unwrap();
        assert_eq!(revoked, id);
        assert!(inbox.inbox.remove(revoked).is_some());
        assert!(inbox.inbox.get(id).is_none());
        assert_eq!(poll.outstanding(), None);
        assert_eq!(poll.destination(), None);
        assert_eq!(poll.ready(), None);
        assert_eq!(poll.disable(), None);
        poll.tick(true);
        assert_eq!(poll.ready(), None);
    }
}

#[test]
fn failed_acknowledgement_can_disable_without_retaining_pending_work() {
    let mut poll = poll::PollState::default();
    poll.configure(19);
    poll.tick(false);
    poll.sent(101);
    poll.tick(true);
    poll.acknowledge(101);
    // Scheduler rejects a nonzero reply after collecting its completed entry.
    assert_eq!(poll.disable(), None);
    assert_eq!(poll.destination(), None);
    assert_eq!(poll.ready(), None);
    poll.configure(29);
    assert_eq!(poll.ready(), None);
}

#[test]
fn blk_and_uart_bookkeeping_are_independent() {
    let mut blk = poll::PollState::default();
    let mut uart = uart::PollState::default();
    blk.configure(19);
    uart.configure(29);
    blk.tick(true);
    assert_eq!(uart.ready(), None);
    blk.sent(101);
    uart.tick();
    assert_eq!(uart.ready(), Some(29));
    uart.sent(102);
    blk.tick(true);
    uart.acknowledge(102);
    assert_eq!(blk.outstanding(), Some(101));
    assert_eq!(uart.outstanding(), None);
    uart.tick();
    blk.disable();
    assert_eq!(uart.destination(), Some(29));
    assert_eq!(uart.ready(), Some(29));
    uart.disable();
    assert_eq!(blk.destination(), None);
}

// Simulate the successful copy-out commit through the unified event API.
fn deliver_event(state: &mut ipc::IpcState) -> Option<usize> {
    let event = state.get_pending_event()?;
    assert_eq!(event.kind, abi::IPC_EVENT_REQUEST);
    state.mark_event_delivered(event);
    Some(event.id)
}
