use core::sync::atomic::{AtomicUsize, Ordering};

// Match the still-active kernel periodic flush: tick 1, then every ten ticks.
pub const PERIODIC_FLUSH_TICKS: usize = 10;
const PENDING: usize = 1;
const FLUSH_DUE: usize = 2;

/// Interrupt-side bookkeeping. Flags are collected together so a coalesced
/// flush deadline cannot be separated from the work that delivers it.
pub struct TimerState {
    phase: AtomicUsize,
    flags: AtomicUsize,
}

impl TimerState {
    pub fn poll(&self) {
        self.flags.fetch_or(PENDING, Ordering::Relaxed);
    }
    pub const fn new() -> Self {
        Self {
            phase: AtomicUsize::new(0),
            flags: AtomicUsize::new(0),
        }
    }

    pub fn tick(&self) {
        // Keep the counter bounded rather than changing cadence at usize wrap.
        let phase = self
            .phase
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |phase| {
                Some((phase + 1) % PERIODIC_FLUSH_TICKS)
            })
            .unwrap();
        let due = if phase == 0 { FLUSH_DUE } else { 0 };
        self.flags.fetch_or(PENDING | due, Ordering::Relaxed);
    }

    /// Collect elapsed work, preserving any interrupt arriving after the swap.
    /// These atomics carry only scalar flags, not access to other memory.
    pub fn take(&self) -> Option<bool> {
        let flags = self.flags.swap(0, Ordering::Relaxed);
        (flags & PENDING != 0).then_some(flags & FLUSH_DUE != 0)
    }
}

#[derive(Debug, Default)]
pub struct PollState {
    destination: Option<usize>,
    outstanding: Option<usize>,
    pending: bool,
    due: bool,
}

impl PollState {
    /// Configure the actual boot-allocated server PID before scheduling.
    pub fn configure(&mut self, pid: usize) {
        assert!(self.outstanding.is_none());
        *self = Self {
            destination: Some(pid),
            ..Self::default()
        };
    }

    /// Retain a due flush even when later ticks do not cross another deadline.
    pub fn tick(&mut self, due: bool) {
        self.pending = true;
        self.due |= due;
    }

    pub fn destination(&self) -> Option<usize> {
        self.destination
    }

    pub fn outstanding(&self) -> Option<usize> {
        self.outstanding
    }

    /// At most one notification may be queued or awaiting acknowledgement.
    pub fn ready(&self) -> Option<(usize, bool)> {
        if self.pending && self.outstanding.is_none() {
            self.destination.map(|pid| (pid, self.due))
        } else {
            None
        }
    }

    /// Commit only successful enqueue; failures leave pending/due unchanged.
    pub fn sent(&mut self, id: usize) {
        assert!(self.ready().is_some());
        self.outstanding = Some(id);
        self.pending = false;
        self.due = false;
    }

    pub fn acknowledge(&mut self, id: usize) {
        assert_eq!(self.outstanding, Some(id));
        self.outstanding = None;
    }

    /// Return any request that must also be removed from the peer's inbox.
    pub fn disable(&mut self) -> Option<usize> {
        let id = self.outstanding.take();
        *self = Self::default();
        id
    }
}
