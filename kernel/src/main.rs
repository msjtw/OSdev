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
use alloc::{string::String, vec};
use spin::Once;

use core::arch::global_asm;
use core::panic::PanicInfo;
use core::ptr::write_volatile;

use crate::kernel::{Cpu, Kernel};
use crate::process::trap::init_trap;
use crate::process::trap::trampoline::{userret, uservec};
use crate::virtmemory::{PAGESIZE, RAMEND};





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

#[unsafe(no_mangle)]
pub extern "C" fn main() -> ! {
    // NOTE: without this they are optimized away
    let _ = uservec as *const () as usize;
    let _ = userret as *const () as usize;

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
        servers::tty::client::TTY::set_controlling_session(init.sid.unwrap());
        init.context.ra = init_bootstrap as *const () as usize;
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

        // exec the servers
        for proc in &mut kernel.process_table {
            match proc.pid {
                Some(pid) if pid == uart_pid => servers::uart::boot::prepare(proc, tty_pid),
                Some(pid) if pid == tty_pid => {
                    servers::tty::boot::prepare(proc, uart_pid, terminal_sid, foreground_pgid);
                }
                Some(pid) if pid == blk_pid => servers::blk::boot::prepare(proc),
                _ => {}
            }
        }

        // once all servers are ready mark them runnable
        for proc in &mut kernel.process_table {
            if proc.pid == Some(uart_pid) || proc.pid == Some(tty_pid) || proc.pid == Some(blk_pid)
            {
                proc.state = process::ProcState::Runnable;
            }
        }

        kernel.uart_poll = servers::uart::poll::state::PollState::new(uart_pid);
        kernel.tty_pid = Some(tty_pid);
        kernel.blk_poll = servers::blk::poll::state::PollState::new(blk_pid);
    }
    log::info!("into the schedulervere");
    process::scheduler();
}

// NOTE: BLK is a userspace server, so root filesystem I/O must run from a scheduled process.
// PID 1 mounts the root filesystem through BLK, then execs BusyBox.
fn init_bootstrap() -> ! {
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
        .blk_pid()
        .expect("BLK not configured");
    fs::mount_root(proc, blk_pid).expect("ext4 root mount failed");
    #[cfg(feature = "fs-write-probe")]
    fs::write_probe::run(proc).expect("ext4 write probe failed");
    proc.kexec_with_env(
        String::from("/bin/busybox"),
        vec!["busybox", "sh", "-i"],
        &["PWD=/"],
    )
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
