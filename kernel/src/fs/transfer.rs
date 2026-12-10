use core::{
    cmp::min,
    sync::atomic::{AtomicBool, Ordering::Relaxed},
};

// The mount gate serializes operations; the atomics only provide shared
// access to state from the device callbacks.
pub(super) struct WriteState {
    attempted: AtomicBool,
    faulted: AtomicBool,
}

impl WriteState {
    pub(super) const fn new() -> Self {
        Self {
            attempted: AtomicBool::new(false),
            faulted: AtomicBool::new(false),
        }
    }

    pub(super) fn begin(&self) {
        self.attempted.store(false, Relaxed);
    }

    pub(super) fn attempt(&self) {
        self.attempted.store(true, Relaxed);
    }

    pub(super) fn observe<T, E>(&self, result: Result<T, E>) -> Result<T, E> {
        if result.is_err() && self.attempted.load(Relaxed) {
            self.faulted.store(true, Relaxed);
        }
        result
    }

    pub(super) fn faulted(&self) -> bool {
        self.faulted.load(Relaxed)
    }
}

pub(super) fn segments<E>(
    offset: u64,
    length: usize,
    block_size: usize,
    blocks: u64,
    invalid: E,
    mut transfer: impl FnMut(u64, usize, core::ops::Range<usize>) -> Result<(), E>,
) -> Result<(), E> {
    if length == 0 {
        return Ok(());
    }
    let last = offset.checked_add(length as u64 - 1);
    if !last.is_some_and(|last| last / (block_size as u64) < blocks) {
        return Err(invalid);
    }
    let mut copied = 0;
    while copied < length {
        let position = offset + copied as u64;
        let within = (position % block_size as u64) as usize;
        let count = min(block_size - within, length - copied);
        transfer(position / block_size as u64, within, copied..copied + count)?;
        copied += count;
    }
    Ok(())
}

pub(super) fn write<C, E>(
    context: &mut C,
    offset: u64,
    data: &[u8],
    scratch: &mut [u8],
    blocks: u64,
    invalid: E,
    mut read_block: impl FnMut(&mut C, u64, &mut [u8]) -> Result<(), E>,
    mut write_block: impl FnMut(&mut C, u64, &[u8]) -> Result<(), E>,
) -> Result<(), E> {
    segments(
        offset,
        data.len(),
        scratch.len(),
        blocks,
        invalid,
        |index, within, range| {
            let bytes = &data[range];
            if bytes.len() == scratch.len() {
                return write_block(context, index, bytes);
            }
            read_block(context, index, scratch)?;
            scratch[within..within + bytes.len()].copy_from_slice(bytes);
            write_block(context, index, scratch)
        },
    )
}
