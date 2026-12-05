pub mod trampoline;
pub mod trapframe;

use core::arch::naked_asm;

use crate::{
    KERNEL,
    csr::SSTATUS_SPP,
    kernel::syscall::syscall,
    log,
    process::{ProcState, Process, prepare_return, signals},
    read_csr, read_csr64, write_csr, write_csr64,
};

const SIE_SEIE: usize = 1 << 9;
const SIE_STIE: usize = 1 << 5;
const SSTATUS_SIE: usize = 1 << 1;
// One millisecond polling keeps single-flight userspace block reads practical.
// Preserve UART and writeback's former 100 ms logical tick below.
const TIMER_INTERVAL: u64 = 10_000;
static POLL_PHASE: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(0);

pub fn init_trap() {
    unsafe {
        write_csr!(stvec, kernelvec as *const () as u32);

        // Request the first Sstc timer interrupt. Subsequent ticks are armed
        // by timer(); without this initial compare value, TTY polling never
        // runs and a shell blocks forever waiting for stdin.
        let time = read_csr64!(time);
        write_csr64!(stimecmp, time.wrapping_add(TIMER_INTERVAL));

        let sie = read_csr!(sie);
        write_csr!(sie, sie | SIE_SEIE | SIE_STIE);
        // let sie = read_csr!(sie);

        // let sstatus = read_csr!(sstatus);
        // print!("sstatus: {:b}\n", sstatus);
        // write_csr!(sstatus, sstatus | 0b10);
        // let sstatus = read_csr!(sstatus);
        // print!("sstatus: {:b}\n", sstatus);aa
    }
}

pub unsafe fn interrupt_on() {
    unsafe {
        let sstatus = read_csr!(sstatus);
        write_csr!(sstatus, sstatus | SSTATUS_SIE);
    }
}

pub unsafe fn interrupt_off() {
    unsafe {
        let sstatus = read_csr!(sstatus);
        write_csr!(sstatus, sstatus & !SSTATUS_SIE);
    }
}

pub fn interrupt_read() -> bool {
    let state = unsafe {
        let sstatus = read_csr!(sstatus);
        sstatus & SSTATUS_SIE
    };
    state != 0
}

#[unsafe(naked)]
pub extern "C" fn kernelvec() {
    naked_asm!(
        "
        .align 4
        # make room to save registers.
        addi sp, sp, -128

        # save caller-saved registers.
        sw ra, 0(sp)
        # sw sp, 4(sp)
        sw gp, 8(sp)
        sw tp, 12(sp)
        sw t0, 16(sp)
        sw t1, 20(sp)
        sw t2, 24(sp)
        sw a0, 36(sp)
        sw a1, 40(sp)
        sw a2, 44(sp)
        sw a3, 48(sp)
        sw a4, 52(sp)
        sw a5, 56(sp)
        sw a6, 60(sp)
        sw a7, 64(sp)
        sw t3, 108(sp)
        sw t4, 112(sp)
        sw t5, 116(sp)
        sw t6, 120(sp)

        # call the C trap handler in trap.c
        call kerneltrap

        # restore registers.
        lw ra, 0(sp)
        # lw sp, 4(sp)
        lw gp, 8(sp)
        # not tp (contains hartid), in case we moved CPUs
        lw t0, 16(sp)
        lw t1, 20(sp)
        lw t2, 24(sp)
        lw a0, 36(sp)
        lw a1, 40(sp)
        lw a2, 44(sp)
        lw a3, 48(sp)
        lw a4, 52(sp)
        lw a5, 56(sp)
        lw a6, 60(sp)
        lw a7, 64(sp)
        lw t3, 108(sp)
        lw t4, 112(sp)
        lw t5, 116(sp)
        lw t6, 120(sp)

        addi sp, sp, 128

        # return to whatever we were doing in the kernel.
        sret
        "
    );
}
#[unsafe(no_mangle)]
extern "C" fn kerneltrap() {
    unsafe {
        let sepc = read_csr!(sepc);
        let sstatus = read_csr!(sstatus);
        let scause = read_csr!(scause);
        let stval = read_csr!(stval);

        if (sstatus & SSTATUS_SPP as usize) == 0 {
            panic!("kerneltrap: not from supervisor mode");
        }
        if interrupt_read() {
            panic!("kerneltrap: interrupts enabled");
        }

        let mut pid = None;
        if !(crate::CPU.current).is_null() {
            pid = (*crate::CPU.current).pid;
        }

        log::trace!(
            ">TRAP {:?} sepc=0x{:08x} sstatus=0b{:b} scause=0x{:x} stval=0x{:x}",
            pid,
            sepc,
            sstatus,
            scause,
            stval,
        );
        // kprintln!(">TRAP interrupt: {}", interrupt_read());
        // kprintln!(">TRAP sched locks {}", (crate::CPU).interrupt_off_stack);

        // Because trap originated in kernel it coudl (what?)
        let proc = if !crate::CPU.current.is_null() {
            Some(&mut (*crate::CPU.current))
        } else {
            None
        };
        match scause {
            0x80000005 => timer(proc),
            _ => {
                log::logln!(
                    "kernel trap: pid={:?} scause=0x{:x} stval=0x{:x} sepc=0x{:x}",
                    pid,
                    scause,
                    stval,
                    sepc,
                );
                panic!("unhandled kernel trap");
            }
        }

        write_csr!(sepc, sepc);
        write_csr!(sstatus, sstatus);
    }
}

pub extern "C" fn usertrap() -> usize {
    unsafe {
        let sepc = read_csr!(sepc);
        let sstatus = read_csr!(sstatus);
        let scause = read_csr!(scause);
        let stval = read_csr!(stval);
        if crate::CPU.current.is_null() {
            panic!("null current")
        }
        let proc = &mut (*crate::CPU.current);

        // kernel = &mut crate::CPU;

        if (sstatus & SSTATUS_SPP as usize) != 0 {
            panic!("usertrap: not from user mode");
        }
        if interrupt_read() {
            panic!("usertrap: interrupts enabled");
        }

        log::trace!(
            "user>pid {:?} TRAP sepc=0x{:08x} sstatus=0b{:b} scause=0x{:x}",
            proc.pid,
            sepc,
            sstatus,
            scause
        );
        // log::debug!("user> interrupt: {}", interrupt_read());
        // log::debug!("user> sched locks {}", (crate::CPU).interrupt_off_stack);

        // switch to kernel trap
        let kernelvec = kernelvec as *const () as u32;
        write_csr!(stvec, kernelvec);

        proc.trapframe.epc = sepc;

        match scause {
            8 => {
                // syscall
                proc.trapframe.epc += 4;

                // with right trapvec enable interrupts
                // NOTE: We cant enable them on timer interrupt because
                // it will immidiatly trap to kernelvec and mess up sp.
                interrupt_on();

                syscall(&mut (*crate::CPU.current));
            }
            0x80000005 => timer(Some(proc)),
            0 | 1 | 2 | 4 | 5 | 6 | 7 | 12 | 13 | 15 => {
                let signal = match scause {
                    12 | 13 | 15 => 11, // SIGSEGV: page fault
                    2 => 4,             // SIGILL: illegal instruction
                    _ => 7,             // SIGBUS: misalignment/access fault
                };
                proc.fault_exit(signal, scause, stval, sepc);
            }
            _ => panic!(
                "user> cause 0x{:x}, val: 0x{:x} sepc: 0x{:x}",
                scause, stval, sepc
            ),
        }
        signals::deliver_pending(proc);
        prepare_return(proc);
        let satp = proc.pagetable.get_satp();
        satp.into()
    }
}

unsafe fn timer(proc: Option<&mut Process>) {
    unsafe {
        let time = read_csr64!(time);
        let next = time.wrapping_add(TIMER_INTERVAL);
        // print!("user>time: 0x{:x}, next timer on: 0x{:x}\n", time, next);
        write_csr64!(stimecmp, next);

        let phase = POLL_PHASE.try_update(
            core::sync::atomic::Ordering::Relaxed,
            core::sync::atomic::Ordering::Relaxed,
            |phase| Some((phase + 1) % 100),
        ).unwrap();
        if phase == 0 {
            crate::servers::uart::poll::request_poll();
        }
        // Only marks atomic state; IPC delivery runs in scheduler context.
        crate::servers::blk::poll::request_poll_due(phase == 0);

        // wakeup timer sleeping processes
        {
            let mut kernel = KERNEL.get().unwrap().lock();
            for sleeping_proc in &mut kernel.process_table {
                sleeping_proc.lock.lock_manual();
                if sleeping_proc.state == ProcState::Sleeping
                    && sleeping_proc
                        .wake_at
                        .is_some_and(|wake_at| time.wrapping_sub(wake_at) as i64 >= 0)
                {
                    sleeping_proc.wake_at = None;
                    sleeping_proc.state = ProcState::Runnable;
                }
                sleeping_proc.lock.unlock_manual();
            }
        }

        if let Some(proc) = proc {
            proc.yeld();
        }
    }
}
