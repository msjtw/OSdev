use super::dma::Reservation;
use crate::process::Process;
use crate::virtmemory::{PAGESIZE, PTE_R, PTE_U, PTE_W};
use alloc::{format, vec};
use core::ptr::read_volatile;

const BLK_IMAGE: &[u8] =
    include_bytes!("../../../../driver_blk/target/riscv32ima-unknown-none-elf/release/blk_driver");
const BLK_DMA_VIRTUAL: usize = 0x3000_0000;

pub(crate) fn prepare(blk: &mut Process) {
    let mmio = select_mmio().expect("failed to find BLK MMIO device");
    let reservation = Reservation::reserve().expect("failed to reserve BLK DMA workspace");
    let blk_args = [
        format!("{mmio:#x}"),
        format!("{BLK_DMA_VIRTUAL:#x}"),
        format!("{:#x}", reservation.physical_base()),
        format!("{}", reservation.size()),
    ];
    blk.kexec_bytes(
        BLK_IMAGE,
        vec![
            "blk_driver",
            &blk_args[0],
            &blk_args[1],
            &blk_args[2],
            &blk_args[3],
        ],
    )
    .expect("failed to exec BLK");
    blk.pagetable
        .pagetable
        .map(mmio, mmio, PAGESIZE, PTE_U | PTE_R | PTE_W)
        .expect("failed to map BLK MMIO");
    reservation
        .map_into(blk, BLK_DMA_VIRTUAL)
        .expect("failed to map BLK DMA workspace");
}

fn select_mmio() -> Result<usize, ()> {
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
