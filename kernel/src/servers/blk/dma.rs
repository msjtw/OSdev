//! Boot-only reservation. No Drop: device-visible RAM survives process teardown.
use crate::{HEAP_ALLOCATOR, process::Process};
use serverlib::blk::DMA_WORKSPACE_BYTES;
use crate::virtmemory::PAGESIZE;
use core::alloc::{GlobalAlloc, Layout};
use core::sync::atomic::{AtomicBool, Ordering};
use spin::Once;

static RESERVED: Once<Reservation> = Once::new();

pub struct Reservation {
    physical_base: usize,
    size: usize,
    claimed: AtomicBool,
}

impl Reservation {
    pub fn physical_base(&self) -> usize { self.physical_base }
    pub fn size(&self) -> usize { self.size }
    /// Reserve the single boot workspace; intentionally never return it to the heap.
    pub fn reserve() -> Result<&'static Self, ()> {
        RESERVED.try_call_once(|| {
            let layout = Layout::from_size_align(DMA_WORKSPACE_BYTES, PAGESIZE).map_err(|_| ())?;
            let pointer = unsafe { HEAP_ALLOCATOR.alloc_zeroed(layout) };
            if pointer.is_null() {
                return Err(());
            }
            Ok(Self {
                physical_base: pointer as usize,
                size: DMA_WORKSPACE_BYTES,
                claimed: AtomicBool::new(false),
            })
        })
    }

    /// Map only reserved external pages; they are never owned by the process.
    pub fn map_into(&self, proc: &mut Process, virtual_base: usize) -> Result<(), ()> {
        if virtual_base == 0 || virtual_base % PAGESIZE != 0
            || self.physical_base == 0 || self.physical_base % PAGESIZE != 0
            || self.size != DMA_WORKSPACE_BYTES || self.size % PAGESIZE != 0 {
            return Err(());
        }
        virtual_base.checked_add(self.size).ok_or(())?;
        self.physical_base.checked_add(self.size).ok_or(())?;
        if self.claimed.swap(true, Ordering::AcqRel) {
            return Err(());
        }
        if proc
            .pagetable
            .map_blk_dma(virtual_base, self.physical_base, self.size)
            .is_err()
        {
            self.claimed.store(false, Ordering::Release);
            return Err(());
        }
        Ok(())
    }
}
