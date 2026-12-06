#[derive(Debug, Default)]
pub struct PollState {
    uart_pid: Option<usize>,
    outstanding_poll_id: Option<usize>,
    pending_poll: bool,
}

impl PollState {
    pub fn new(uart_pid: usize) -> Self {
        Self {
            uart_pid: Some(uart_pid),
            ..Self::default()
        }
    }

    pub fn tick(&mut self) {
        self.pending_poll = true;
    }

    pub fn uart_pid(&self) -> Option<usize> {
        self.uart_pid
    }

    pub fn outstanding_poll_id(&self) -> Option<usize> {
        self.outstanding_poll_id
    }

    // Return the UART PID if a poll is pending and no poll is outstanding.
    pub fn ready(&self) -> Option<usize> {
        if self.pending_poll && self.outstanding_poll_id.is_none() {
            self.uart_pid
        } else {
            None
        }
    }

    pub fn mark_sent(&mut self, id: usize) {
        assert!(self.ready().is_some());
        self.outstanding_poll_id = Some(id);
        self.pending_poll = false;
    }

    pub fn mark_replied(&mut self, id: usize) {
        assert_eq!(self.outstanding_poll_id, Some(id));
        self.outstanding_poll_id = None;
    }

    // Return outstanding poll id
    pub fn disable(&mut self) -> Option<usize> {
        self.uart_pid = None;
        self.pending_poll = false;
        self.outstanding_poll_id.take()
    }
}
