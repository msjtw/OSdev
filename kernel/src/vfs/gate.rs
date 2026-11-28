//! Per-open serialization. KERNEL orders waiter publication against wakeup.
use crate::{KERNEL, lock::IntMutex, process::{Process, ProcState}};

pub(super) struct Gate(IntMutex<bool>);

impl Gate {
    pub fn new() -> Self { Self(IntMutex::new(false)) }

    pub fn enter(&self, proc: &mut Process) -> Guard<'_> {
        loop {
            let kernel = KERNEL.get().unwrap().lock();
            let mut busy = self.0.lock();
            if !*busy {
                *busy = true;
                return Guard(self);
            }
            unsafe { proc.lock.lock_manual() };
            proc.sleep_channel = Some(self as *const Self as usize);
            proc.state = ProcState::Sleeping;
            drop(busy);
            drop(kernel);
            unsafe { proc.sleep_locked() };
        }
    }
}

pub(super) struct Guard<'a>(&'a Gate);

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        let mut kernel = KERNEL.get().unwrap().lock();
        *self.0.0.lock() = false;
        kernel.wakeup(Some(self.0 as *const Gate as usize), true);
    }
}
