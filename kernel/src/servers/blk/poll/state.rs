// Mark a flush due on the first tick and every 1,000 ticks after that.
const PERIODIC_FLUSH_TICKS: usize = 1_000;

#[derive(Debug, Default)]
pub struct PollState {
    blk_pid: Option<usize>,
    outstanding_poll_id: Option<usize>,
    pending_poll: bool,
    flush_due: bool,
    flush_phase: usize,
}

impl PollState {
    /// Configure the actual boot-allocated server PID before scheduling.
    pub fn new(blk_pid: usize) -> Self {
        Self {
            blk_pid: Some(blk_pid),
            ..Self::default()
        }
    }

    /// Retain a due flush even when later ticks do not cross another deadline.
    pub fn tick(&mut self) {
        self.pending_poll = true;
        self.flush_due |= self.flush_phase == 0;
        self.flush_phase = (self.flush_phase + 1) % PERIODIC_FLUSH_TICKS;
    }

    pub fn blk_pid(&self) -> Option<usize> {
        self.blk_pid
    }

    pub fn outstanding_poll_id(&self) -> Option<usize> {
        self.outstanding_poll_id
    }

    /// At most one notification may be queued or awaiting acknowledgement.
    pub fn ready(&self) -> Option<(usize, bool)> {
        if self.pending_poll && self.outstanding_poll_id.is_none() {
            self.blk_pid.map(|pid| (pid, self.flush_due))
        } else {
            None
        }
    }

    /// Record a successful enqueue; failures leave pending work and flush deadlines intact.
    pub fn mark_sent(&mut self, id: usize) {
        assert!(self.ready().is_some());
        self.outstanding_poll_id = Some(id);
        self.pending_poll = false;
        self.flush_due = false;
    }

    pub fn mark_replied(&mut self, id: usize) {
        assert_eq!(self.outstanding_poll_id, Some(id));
        self.outstanding_poll_id = None;
    }

    // Return any request that must also be removed from the peer's inbox.
    pub fn disable(&mut self) -> Option<usize> {
        let id = self.outstanding_poll_id.take();
        *self = Self::default();
        id
    }
}
