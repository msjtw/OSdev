pub(crate) mod client;
pub(crate) mod dma;
pub(crate) mod poll;

use crate::virtmemory::PAGESIZE;
use core::ptr::read_volatile;

pub(crate) fn select_mmio() -> Result<usize, ()> {
    for base in (0x1000_1000usize..=0x1000_8000).step_by(PAGESIZE) {
        // Identity reads are the kernel's only device access.
        let magic = unsafe { read_volatile(base as *const u32) };
        let id = unsafe { read_volatile((base + 8) as *const u32) };
        if magic == 0x7472_6976 && id == 2 {
            return Ok(base);
        }
    }
    Err(())
}
