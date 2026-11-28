//! Production gate with host locks and park/unpark scheduling boundaries.
use std::sync::{Arc, Condvar, Mutex, OnceLock, mpsc};
type Wake = Arc<(Mutex<bool>, Condvar)>;

mod lock {
    pub struct IntMutex<T>(std::sync::Mutex<T>);
    impl<T> IntMutex<T> {
        pub fn new(value: T) -> Self { Self(std::sync::Mutex::new(value)) }
        pub fn lock(&self) -> std::sync::MutexGuard<'_, T> { self.0.lock().unwrap() }
    }
}
struct Kernel { waiters: Vec<Wake> }
impl Kernel {
    fn wakeup(&mut self, _: Option<usize>, _: bool) {
        for waiter in &self.waiters {
            *waiter.0.lock().unwrap() = true;
            waiter.1.notify_one();
        }
    }
}
static KERNEL: OnceLock<lock::IntMutex<Kernel>> = OnceLock::new();
static SERIAL: Mutex<()> = Mutex::new(());
mod process {
    pub enum ProcState { Running, Sleeping }
    pub struct Lock;
    impl Lock { pub unsafe fn lock_manual(&self) {} }
    pub struct Process {
        pub lock: Lock,
        pub sleep_channel: Option<usize>,
        pub state: ProcState,
        pub slept: Option<std::sync::mpsc::Sender<()>>,
        pub park_permit: Option<std::sync::mpsc::Receiver<()>>,
        pub wake: crate::Wake,
    }
    impl Process {
        pub fn new() -> Self {
            Self { lock: Lock, sleep_channel: None, state: ProcState::Running,
                slept: None, park_permit: None,
                wake: std::sync::Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new())) }
        }
        pub unsafe fn sleep_locked(&mut self) {
            assert!(matches!(self.state, ProcState::Sleeping));
            assert!(self.sleep_channel.is_some());
            // Prove both production locks were released before parking.
            drop(crate::KERNEL.get().unwrap().lock());
            if let Some(sender) = &self.slept { sender.send(()).unwrap(); }
            if let Some(permit) = &self.park_permit { permit.recv().unwrap(); }
            let mut ready = self.wake.0.lock().unwrap();
            while !*ready { ready = self.wake.1.wait(ready).unwrap(); }
            *ready = false;
            self.state = ProcState::Running;
        }
    }
}
#[path = "../../src/vfs/gate.rs"]
mod gate;

#[test]
fn contention_sleeps_release_wakes_and_early_error_releases() {
    let _serial = SERIAL.lock().unwrap();
    let kernel = KERNEL.get_or_init(|| lock::IntMutex::new(Kernel { waiters: vec![] }));
    let gate = std::sync::Arc::new(gate::Gate::new());
    let mut owner = process::Process::new();
    let held = gate.enter(&mut owner);
    let (slept_tx, slept_rx) = mpsc::channel();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let (park_tx, park_rx) = mpsc::channel();
    let other = gate.clone();
    let mut proc = process::Process::new();
    kernel.lock().waiters.push(proc.wake.clone());
    let waiter = std::thread::spawn(move || {
        proc.slept = Some(slept_tx);
        proc.park_permit = Some(park_rx);
        let _guard = other.enter(&mut proc);
        entered_tx.send(()).unwrap();
        release_rx.recv().unwrap();
    });
    slept_rx.recv().unwrap();
    assert!(entered_rx.try_recv().is_err());
    // A spurious wake cannot acquire a still-held gate.
    kernel.lock().wakeup(None, true);
    park_tx.send(()).unwrap();
    slept_rx.recv().unwrap();
    assert!(entered_rx.try_recv().is_err());
    // Wake happens before the waiter actually parks: it must not be lost.
    drop(held);
    park_tx.send(()).unwrap();
    entered_rx.recv().unwrap();
    release_tx.send(()).unwrap();
    waiter.join().unwrap();
    kernel.lock().waiters.clear();
    fn fails(gate: &gate::Gate, proc: &mut process::Process) -> Result<(), ()> {
        let _guard = gate.enter(proc);
        Err(())
    }
    assert!(fails(&gate, &mut owner).is_err());
    let _again = gate.enter(&mut owner);
}
