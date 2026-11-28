//! Boot resource provisioning only. Never negotiates or resets the device.
use alloc::{format, vec};
use crate::{kernel::Kernel, process::{ProcState, blk_dma::Reservation},
    virtmemory::{PAGESIZE, PTE_R, PTE_U, PTE_W}};

const IMAGE: &[u8] = include_bytes!(
    "../../../driver_blk/target/riscv32ima-unknown-none-elf/release/blk_driver");
const DMA_VIRTUAL: usize = 0x3000_0000;

fn select_mmio() -> Result<usize, ()> {
    for base in (0x1000_1000usize..=0x1000_8000).step_by(PAGESIZE) {
        // Identity reads are the kernel's only device access.
        let magic = unsafe { core::ptr::read_volatile(base as *const u32) };
        let id = unsafe { core::ptr::read_volatile((base + 8) as *const u32) };
        if magic == 0x7472_6976 && id == 2 { return Ok(base); }
    }
    Err(())
}

/// Provision the sole block owner before scheduling filesystem startup.
/// A failure is fatal to boot: there is deliberately no hardware fallback.
pub fn provision(kernel: &mut Kernel) -> Result<usize, ()> {
    let mmio = select_mmio()?;
    let reservation = Reservation::reserve()?;
    let proc = kernel.allocproc().ok_or(())?;
    unsafe { proc.lock.unlock_manual() };
    let pid = proc.pid.ok_or(())?;
    let args = [
        format!("{mmio:#x}"),
        format!("{DMA_VIRTUAL:#x}"),
        format!("{:#x}", reservation.physical_base()),
        format!("{}", reservation.size()),
    ];
    proc.kexec_bytes(IMAGE, vec!["blk_driver", &args[0], &args[1], &args[2], &args[3]])
        .map_err(|_| ())?;
    // kexec replaces the address space; install external mappings afterward.
    proc.pagetable.pagetable.map(mmio, mmio, PAGESIZE, PTE_U | PTE_R | PTE_W)?;
    reservation.map_into(proc, DMA_VIRTUAL)?;
    proc.state = ProcState::Runnable;
    kernel.blk_poll.configure(pid);
    Ok(pid)
}
