#![no_std]
#![no_main]
#![feature(allocator_api)]
#![allow(static_mut_refs)]

pub mod allocator;
mod csr;
mod drivers;
pub mod errno;
mod fs;
mod ipc;
mod kernel;
pub mod lock;
mod log;
mod process;
mod servers;
pub mod structures;
pub mod vfs;
pub mod virtmemory;

extern crate alloc;
use alloc::{format, string::String, vec};
use spin::Once;

use core::arch::global_asm;
use core::panic::PanicInfo;
use core::ptr::{read_volatile, write_volatile};

use crate::kernel::{Cpu, Kernel};
use crate::servers::blk_dma::Reservation;
use crate::process::trap::init_trap;
use crate::process::trap::trampoline::{userret, uservec};
use crate::virtmemory::{PAGESIZE, PTE_R, PTE_U, PTE_W, RAMEND, UART};

const UART_IMAGE: &[u8] =
    include_bytes!("../../driver_uart/target/riscv32ima-unknown-none-elf/release/uart_driver");
const TTY_IMAGE: &[u8] =
    include_bytes!("../../driver_tty/target/riscv32ima-unknown-none-elf/release/tty_driver");
const BLK_IMAGE: &[u8] =
    include_bytes!("../../driver_blk/target/riscv32ima-unknown-none-elf/release/blk_driver");
const BLK_DMA_VIRTUAL: usize = 0x3000_0000;

#[global_allocator]
static HEAP_ALLOCATOR: allocator::LockedHeap<32> = allocator::LockedHeap::<32>::new();

static FRAME_ALLOCATOR: allocator::FrameAllocator = allocator::FrameAllocator {};

static mut CPU: Cpu = Cpu::new();
static KERNEL: Once<lock::IntMutex<Kernel>> = Once::new();

global_asm!(
    "
    .global _entry
    .extern _STACK_PTR
    .extern stack

    .section .text.boot

    _entry:
        la sp, _STACK_PTR
        call main

    park:
        j park
    "
);

// FIX: Stack guard pages don't work,
// stack-overflow causes infinite trapping.

fn select_blk_mmio() -> Result<usize, ()> {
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

#[unsafe(no_mangle)]
pub extern "C" fn main() -> ! {
    // NOTE: without this they are optimized away
    let _ = uservec as *const () as usize;
    let _ = userret as *const () as usize;

    // TODO: How to implement memory so all accesses don't have to be unsafe.
    //       Can I map a slice [u8] over whole available ram?

    // Init physical memory allocator.
    unsafe {
        let ekernel = &virtmemory::ekernel as *const usize as usize;
        HEAP_ALLOCATOR
            .lock()
            .init(ekernel, RAMEND as usize - ekernel);
    }

    log::enable(log::INFO | log::ERROR);

    init_trap();
    KERNEL.call_once(|| lock::IntMutex::new(Kernel::default()));
    {
        let mut kernel = KERNEL.get().unwrap().lock();

        log::info!("Hello world");

        kernel.init().expect("Kernel init fail");

        kernel.initproc(32).unwrap();
        kernel
            .kvm
            .as_mut()
            .expect("KVM not initialized")
            .start_kvm();
        log::info!("Virt started");

        // Start init
        let init = kernel.allocproc().unwrap();
        assert_eq!(init.pid, Some(process::INIT_PID));
        unsafe { init.lock.unlock_manual() };
        init.fds = process::initial_tty_fds();
        init.sid = init.pid;
        init.pgid = init.pid;
        process::tty::TTY::set_controlling_session(init.sid.unwrap());
        init.context.ra = init_start as *const () as usize;
        init.state = process::ProcState::Runnable;
        let terminal_sid = init.sid.unwrap();
        let foreground_pgid = init.pgid.unwrap();

        // prepare uart, tty and blk servers
        let uart = kernel.allocproc().unwrap();
        unsafe { uart.lock.unlock_manual() };
        let uart_pid = uart.pid.unwrap();

        let tty = kernel.allocproc().unwrap();
        unsafe { tty.lock.unlock_manual() };
        let tty_pid = tty.pid.unwrap();

        let blk = kernel.allocproc().unwrap();
        unsafe { blk.lock.unlock_manual() };
        let blk_pid = blk.pid.unwrap();

        // UART server
        // to fight borrow checker
        let uart_address = format!("{UART:#x}");
        let uart = kernel
            .process_table
            .iter_mut()
            .find(|proc| proc.pid == Some(uart_pid))
            .unwrap();
        uart.kexec_bytes(
            UART_IMAGE,
            vec!["uart", &uart_address, &format!("{tty_pid}")],
        )
        .expect("failed to exec uart");
        // map the uart page
        uart.pagetable
            .pagetable
            .map(UART, UART, PAGESIZE, PTE_U | PTE_R | PTE_W)
            .expect("failed to map UART");

        // TTY server
        let terminal_sid_arg = format!("{terminal_sid}");
        let foreground_arg = format!("{foreground_pgid}");
        let tty = kernel
            .process_table
            .iter_mut()
            .find(|proc| proc.pid == Some(tty_pid))
            .unwrap();
        tty.kexec_bytes(
            TTY_IMAGE,
            vec![
                "tty",
                &format!("{uart_pid}"),
                &terminal_sid_arg,
                &foreground_arg,
            ],
        )
        .expect("failed to exec tty");

        // BLK server
        let mmio = select_blk_mmio().expect("failed to find BLK MMIO device");
        let reservation = Reservation::reserve().expect("failed to reserve BLK DMA workspace");
        let blk_args = [
            format!("{mmio:#x}"),
            format!("{BLK_DMA_VIRTUAL:#x}"),
            format!("{:#x}", reservation.physical_base()),
            format!("{}", reservation.size()),
        ];
        let blk = kernel
            .process_table
            .iter_mut()
            .find(|proc| proc.pid == Some(blk_pid))
            .unwrap();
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

        // once all servers are ready mark them runnable
        for proc in &mut kernel.process_table {
            if proc.pid == Some(uart_pid) || proc.pid == Some(tty_pid) || proc.pid == Some(blk_pid)
            {
                proc.state = process::ProcState::Runnable;
            }
        }

        kernel.uart_poll.configure(uart_pid);
        kernel.tty_pid = Some(tty_pid);
        kernel.blk_poll.configure(blk_pid);
    }
    log::info!("into the schedulervere");
    process::scheduler();
}

/// First scheduled entry for PID 1; never runs on the boot stack.
fn init_start() -> ! {
    let proc = unsafe { &mut *CPU.current };
    assert_eq!(proc.pid, Some(process::INIT_PID));
    unsafe {
        proc.lock.unlock_manual();
        write_csr!(stvec, process::trap::kernelvec as *const () as usize);
    }
    assert_eq!(unsafe { CPU.interrupt_off_stack }, 0);
    let sp: usize;
    unsafe { core::arch::asm!("mv {}, sp", out(reg) sp) };
    assert!(sp >= proc.kstack && sp < proc.kstack + process::KERNEL_STACK_PAGES * PAGESIZE);
    unsafe { process::trap::interrupt_on() };
    log::info!("init: scheduled PID 1 startup");
    let blk_pid = KERNEL
        .get()
        .unwrap()
        .lock()
        .blk_poll
        .destination()
        .expect("BLK not configured");
    fs::mount_root(proc, blk_pid).expect("ext4 root mount failed");
    proc.kexec(String::from("/bin/busybox"), vec!["busybox", "sh", "-i"])
        .expect("failed to exec busybox");
    process::return_to_user(proc)
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    log::logln!("Something went wrong. {:?}", info);
    // shutdown qemu
    unsafe {
        write_volatile(0x100000 as *mut u32, 0x5555);
    }
    loop {}
}
