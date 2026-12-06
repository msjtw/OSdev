mod elf;
pub mod fd;
pub mod pipe;
pub mod poll;
pub mod signals;
pub mod trap;
pub(crate) mod terminal;

use alloc::{string::String, vec::Vec};
use core::{
    arch::{asm, naked_asm},
    mem::transmute,
    ptr,
};

use alloc::{boxed::Box, sync::Arc};

use crate::{
    FRAME_ALLOCATOR, KERNEL,
    allocator::FrameAllocator,
    csr::{SSTATUS_SPIE, SSTATUS_SPP},
    errno::Errno,
    ipc,
    lock::IntMutex,
    log,
    process::trap::{
        interrupt_off, interrupt_on, interrupt_read,
        trampoline::{_trampoline, userret, uservec},
        trapframe::Trapframe,
        usertrap,
    },
    read_csr,
    servers::{blk::poll as blk_poll, tty, uart},
    virtmemory::{
        self, PAGESIZE, PTE_R, PTE_W, PTE_X, TRAMPOLINE, USER_STACK_PAGES, USER_STACK_TOP, Uvm,
        copy_out, copy_out_cont,
    },
    write_csr,
};

// NOTE: AAAAAAAAAAAAAAAAAAAAAAAA
// Normaly (in c) 1 page stack for kernel is more than enough.
// But this is rust and fmt (format!) allocates shitload on stack.
pub const KERNEL_STACK_PAGES: usize = 4;

#[macro_export]
macro_rules! KSTACK {
    ($n:expr) => {
        virtmemory::TRAMPOLINE
            - (($n + 1) * virtmemory::PAGESIZE * ($crate::process::KERNEL_STACK_PAGES + 1))
            + virtmemory::PAGESIZE
    };
}

#[derive(Debug, Copy, Clone, Default, PartialEq, Eq)]
pub enum ProcState {
    #[default]
    Unused,
    Used,
    Sleeping,
    Runnable,
    Running,
    Zombie,
    Delete,
}

#[derive(Debug, Copy, Clone)]
pub enum ForkError {
    NoProcess,
    Fault,
    InvalidArgument,
}

struct ForkParams {
    parent_tid: Option<usize>,
    child_tid: Option<usize>,
}

fn fork_param(
    flags: usize,
    stack: usize,
    parent_tid: usize,
    tls: usize,
    child_tid: usize,
) -> Result<ForkParams, ForkError> {
    const SIGCHLD: usize = 17;
    const CSIGNAL_MASK: usize = 0xff;

    const CLONE_PARENT_SETTID: usize = 0x0010_0000;
    const CLONE_CHILD_SETTID: usize = 0x0100_0000;

    let signal = flags & CSIGNAL_MASK;
    let clone_flags = flags & !CSIGNAL_MASK;
    if signal != SIGCHLD
        || clone_flags & !(CLONE_PARENT_SETTID | CLONE_CHILD_SETTID) != 0
        || stack != 0
        || (parent_tid != 0 && clone_flags & CLONE_PARENT_SETTID == 0)
    {
        log::logln!(
            "clone: unsupported options flags={flags:#x} stack={stack:#x} parent_tid={parent_tid:#x} tls={tls:#x} child_tid={child_tid:#x}",
        );
        return Err(ForkError::InvalidArgument);
    }

    Ok(ForkParams {
        parent_tid: (clone_flags & CLONE_PARENT_SETTID != 0).then_some(parent_tid),
        child_tid: (clone_flags & CLONE_CHILD_SETTID != 0).then_some(child_tid),
    })
}

#[repr(C)]
#[derive(Copy, Clone, Default, Debug)]
pub struct Context {
    pub ra: usize,
    pub sp: usize,

    s0: usize,
    s1: usize,
    s2: usize,
    s3: usize,
    s4: usize,
    s5: usize,
    s6: usize,
    s7: usize,
    s8: usize,
    s9: usize,
    s10: usize,
    s11: usize,
}

impl Context {
    pub const fn zero() -> Context {
        Context {
            ra: 0,
            sp: 0,
            s0: 0,
            s1: 0,
            s2: 0,
            s3: 0,
            s4: 0,
            s5: 0,
            s6: 0,
            s7: 0,
            s8: 0,
            s9: 0,
            s10: 0,
            s11: 0,
        }
    }
}

pub fn initial_tty_fds() -> fd::FdTable {
    let tty: Arc<dyn fd::FileOps> = tty::client::TTY::get();
    let mut fds = fd::FdTable::new();
    fds.push(Arc::new(fd::FileDescriptor {
        target: Arc::clone(&tty),
        readable: true,
        writable: false,
    }))
    .expect("initial stdin descriptor must fit");
    for _ in 0..2 {
        fds.push(Arc::new(fd::FileDescriptor {
            target: Arc::clone(&tty),
            readable: false,
            writable: true,
        }))
        .expect("initial stdout/stderr descriptor must fit");
    }
    fds
}

pub const INIT_PID: usize = 1;

#[derive(Debug)]
pub struct Process {
    pub id: usize,           // process table index
    pub pid: Option<usize>,  // classic pid
    pub pgid: Option<usize>, // process group id
    pub sid: Option<usize>,  // session id
    pub state: ProcState,
    pub kstack: usize,              // virt addr of kernel stack page
    pub parent: Option<usize>,      // parent's pid
    pub pagetable: virtmemory::Uvm, // user virt pagetable
    pub context: Context,
    pub xstatus: u32,
    pub term_signal: Option<u32>,
    pub sleep_channel: Option<usize>,
    pub wake_at: Option<u64>, // wakeup time for sleeping processes
    pub trapframe: Box<Trapframe, &'static FrameAllocator>,
    pub lock: IntMutex<()>,
    pub quants: usize,

    // signals
    pub pending_signals: u64,
    pub blocked_signals: u64,
    pub signal_actions: [signals::SigAction; signals::SIGNAL_COUNT],

    pub ipc: ipc::state::IpcState,
    pub(crate) fs_caller: usize,

    // Linux leaves slots after close, so a table entry becomes None while its
    // index remains a valid descriptor number for later reuse.
    pub fds: fd::FdTable,
    pub cwd: Option<String>,
}

impl Process {
    pub fn new(n: usize) -> Result<Process, ()> {
        Ok(Process {
            id: n,
            pid: None,
            pgid: None,
            sid: None,
            state: ProcState::default(),
            kstack: KSTACK!(n),
            parent: None,
            pagetable: virtmemory::Uvm::new()?,
            context: Context::default(),
            xstatus: 0,
            term_signal: None,
            sleep_channel: None,
            wake_at: None,
            pending_signals: 0,
            blocked_signals: 0,
            signal_actions: [signals::SigAction::default(); signals::SIGNAL_COUNT],
            ipc: ipc::state::IpcState::default(),
            fs_caller: 0,
            trapframe: Box::new_in(Trapframe::default(), &FRAME_ALLOCATOR),
            lock: IntMutex::new(()),
            quants: 0,
            fds: fd::FdTable::new(),
            cwd: Some(String::from("/")),
        })
    }

    pub fn free(&mut self) -> Result<(), ()> {
        assert_eq!(self.fs_caller, 0, "process freed inside filesystem scope");
        assert!(self.ipc.outbox.is_empty(), "process freed before IPC cleanup");
        self.ipc = ipc::state::IpcState::default();
        self.pid = None;
        self.pgid = None;
        self.sid = None;
        self.state = ProcState::Unused;
        self.parent = None;
        self.pagetable = virtmemory::Uvm::new()?;
        self.context = Context::default();
        self.xstatus = 0;
        self.term_signal = None;
        self.sleep_channel = None;
        self.wake_at = None;
        self.pending_signals = 0;
        self.blocked_signals = 0;
        self.signal_actions = [signals::SigAction::default(); signals::SIGNAL_COUNT];
        self.trapframe = Box::new_in(Trapframe::default(), &FRAME_ALLOCATOR);
        self.fds = fd::FdTable::new();

        Ok(())
    }

    // NOTE: because yield is a keyword
    pub fn yeld(&mut self) {
        unsafe { self.lock.lock_manual() };
        self.state = ProcState::Runnable;
        unsafe { sched(&mut self.context) };
        unsafe { self.lock.unlock_manual() };
    }

    /// Wake this process if it is sleeping on `channel`, returning whether it woke.
    pub fn wakeup_on(&mut self, channel: Option<usize>) -> bool {
        let _guard = self.lock.lock();
        if self.state == ProcState::Sleeping && self.sleep_channel == channel {
            self.state = ProcState::Runnable;
            return true;
        }
        false
    }

    /// Switch away from the current process after its caller has marked it
    /// Sleeping and acquired `self.lock`. The caller must release any other
    /// locks before calling this so the scheduler can run.
    pub unsafe fn sleep_locked(&mut self) {
        unsafe { sched(&mut self.context) };
        self.sleep_channel = None;
        unsafe { self.lock.unlock_manual() };
    }

    pub fn kfork(
        &mut self,
        flags: usize,
        stack: usize,
        parent_tid: usize,
        tls: usize,
        child_tid: usize,
    ) -> Result<usize, ForkError> {
        let ForkParams {
            parent_tid,
            child_tid,
        } = fork_param(flags, stack, parent_tid, tls, child_tid)?;
        let mut kernel = crate::KERNEL.get().unwrap().lock();
        let child_proc = kernel.allocproc().ok_or(ForkError::NoProcess)?;
        child_proc.trapframe = Box::new_in((*self.trapframe).clone(), &FRAME_ALLOCATOR);
        child_proc.pgid = self.pgid;
        child_proc.sid = self.sid;
        child_proc.blocked_signals = self.blocked_signals;
        child_proc.signal_actions = self.signal_actions;
        let child_pid = child_proc.pid.ok_or(ForkError::NoProcess)?;

        let mut uvm = self.pagetable.clone();
        uvm.init_proc(child_proc)
            .map_err(|()| ForkError::NoProcess)?;
        child_proc.pagetable = uvm;

        child_proc.fds = self.fds.clone();
        child_proc.cwd = self.cwd.clone();

        let pid_bytes = (child_pid as u32).to_ne_bytes();
        if let Some(addr) = child_tid {
            if copy_out_cont(&mut child_proc.pagetable, addr, &pid_bytes).is_err() {
                child_proc.free().ok();
                unsafe { child_proc.lock.unlock_manual() };
                return Err(ForkError::Fault);
            }
        }
        if let Some(addr) = parent_tid {
            if copy_out_cont(&mut self.pagetable, addr, &pid_bytes).is_err() {
                child_proc.free().ok();
                unsafe { child_proc.lock.unlock_manual() };
                return Err(ForkError::Fault);
            }
        }

        // return 0 in child
        child_proc.trapframe.a0 = 0;
        // and cpid in parent
        self.trapframe.a0 = child_pid;

        unsafe { child_proc.lock.unlock_manual() };
        // NOTE: not sure if it's ok
        child_proc.parent = self.pid;

        unsafe { child_proc.lock.lock_manual() };
        child_proc.state = ProcState::Runnable;
        unsafe { child_proc.lock.unlock_manual() };

        Ok(child_pid)
    }

    pub fn kexec(&mut self, path: String, argv: Vec<&str>) -> Result<(), Errno> {
        self.kexec_with_env(path, argv, &[])
    }

    pub fn kexec_with_env(&mut self, path: String, argv: Vec<&str>, env: &[&str]) -> Result<(), Errno> {
        Self::check_exec_args(&argv)?;
        let path = crate::vfs::resolve_path(self.cwd.as_deref().unwrap_or("/"), &path)?;
        let img = crate::fs::with_process(self, || crate::vfs::read_all(&path))?;
        self.kexec_bytes_with_env(&img, argv, env)
    }

    fn check_exec_args(argv: &[&str]) -> Result<(), Errno> {
        let arg_bytes = argv.iter().try_fold(0usize, |total, arg| {
            total.checked_add(arg.len())?.checked_add(1)
        }).ok_or(Errno::E2BIG)?;
        if argv.len() > 64 || arg_bytes > 16 * 1024 {
            return Err(Errno::E2BIG);
        }
        Ok(())
    }

    // Shared ELF/stack loading for filesystem exec and embedded bootstrap images.
    pub fn kexec_bytes(&mut self, img: &[u8], argv: Vec<&str>) -> Result<(), Errno> {
        self.kexec_bytes_with_env(img, argv, &[])
    }

    fn kexec_bytes_with_env(&mut self, img: &[u8], argv: Vec<&str>, env: &[&str]) -> Result<(), Errno> {
        Self::check_exec_args(&argv)?;
        Self::check_exec_args(env)?;
        let entry = elf::get_elf_entry(img).map_err(|_| Errno::ENOEXEC)?;

        let mut pagetree = Uvm::new().map_err(|_| Errno::ENOMEM)?;
        pagetree.init_proc(self).map_err(|_| Errno::ENOMEM)?;

        let mut image_end = 0;
        for segment in elf::get_elf_segments(img).map_err(|_| Errno::ENOEXEC)? {
            if segment.p_type == 3 { // PT_INTERP: dynamic linking is unsupported.
                return Err(Errno::ENOEXEC);
            }
            if segment.p_type != elf::PT_LOAD {
                continue;
            }

            let segment_addr = segment.p_vaddr as usize;
            let memory_size = segment.p_memsz as usize;
            if memory_size == 0 {
                continue;
            }
            // ELF PT_LOAD doesnt have to be page aligned
            // map aligned pages and load
            let page_start = segment_addr & !(PAGESIZE - 1);
            let page_offset = segment_addr - page_start;
            let map_size = page_offset
                .checked_add(memory_size)
                .and_then(|size| size.checked_add(PAGESIZE - 1))
                .map(|size| size & !(PAGESIZE - 1))
                .ok_or(Errno::ENOEXEC)?;
            let map_end = page_start.checked_add(map_size).ok_or(Errno::ENOEXEC)?;
            let data = elf::segment_bytes(img, &segment).ok_or(Errno::ENOEXEC)?;

            pagetree
                .map_elf_segment(page_start, map_size, elf_flags_to_pte(segment.p_flags))
                .map_err(|_| Errno::ENOMEM)?;
            image_end = image_end.max(map_end);

            pagetree.load(segment_addr, data).map_err(|_| Errno::ENOEXEC)?;
        }

        let heap_base = image_end;

        // STACK (in reverse):
        //
        //     argc
        //     argv[0]
        //     ...
        //     argv[argc - 1]
        //     NULL
        //     envp[]
        //     NULL
        //     auxv (NULL)

        // Create userstack just below trapframe
        let stack_top = USER_STACK_TOP;
        let stack_base = stack_top - USER_STACK_PAGES * PAGESIZE;
        pagetree
            .map(stack_base, USER_STACK_PAGES * PAGESIZE, PTE_W | PTE_R)
            .map_err(|_| Errno::ENOMEM)?;

        let mut sp = stack_top;

        // copy args onto string
        let mut arg_ptrs: Vec<usize> = Vec::with_capacity(argv.len());

        for arg in argv.iter().rev() {
            let bytes = arg.as_bytes();

            // null terminate
            let size = bytes.len().checked_add(1).ok_or(Errno::E2BIG)?;

            if sp < stack_base + size {
                return Err(Errno::E2BIG);
            }

            sp -= size;

            copy_out_cont(&mut pagetree, sp, bytes).map_err(|_| Errno::E2BIG)?;

            // write terminating '\0'.
            copy_out(&mut pagetree, sp + bytes.len(), 0u8).map_err(|_| Errno::E2BIG)?;

            arg_ptrs.push(sp);
        }

        // copied arguments in reverse
        arg_ptrs.reverse();

        let mut env_ptrs = Vec::with_capacity(env.len());
        for value in env {
            let bytes = value.as_bytes();
            let size = bytes.len().checked_add(1).ok_or(Errno::E2BIG)?;
            sp = sp.checked_sub(size).filter(|&addr| addr >= stack_base).ok_or(Errno::E2BIG)?;
            copy_out_cont(&mut pagetree, sp, bytes).map_err(|_| Errno::E2BIG)?;
            copy_out(&mut pagetree, sp + bytes.len(), 0u8).map_err(|_| Errno::E2BIG)?;
            env_ptrs.push(sp);
        }

        // musl needs AT_PAGESZ from auxv.
        let argc = argv.len();
        let word_size = size_of::<usize>();

        // check for space
        // argc, argv[], argv NULL, envp[], envp NULL, AT_PAGESZ, and AT_NULL.
        let left_to_write = argc.checked_add(7)
            .and_then(|words| words.checked_add(env.len()))
            .and_then(|words| words.checked_mul(word_size)).ok_or(Errno::E2BIG)?;
        let final_sp = sp.checked_sub(left_to_write).ok_or(Errno::E2BIG)? & !0xf;
        if final_sp < stack_base {
            return Err(Errno::E2BIG);
        }
        // Place padding above the startup frame so argc remains at the final,
        // 16-byte-aligned SP rather than aligning only the argument strings.
        sp = final_sp + left_to_write;

        // auxv: AT_NULL, 0
        sp -= word_size;
        copy_out(&mut pagetree, sp, 0usize).map_err(|_| Errno::E2BIG)?;
        sp -= word_size;
        copy_out(&mut pagetree, sp, 0usize).map_err(|_| Errno::E2BIG)?;
        // auxv: AT_PAGESZ, page size
        sp -= word_size;
        copy_out(&mut pagetree, sp, PAGESIZE).map_err(|_| Errno::E2BIG)?;
        sp -= word_size;
        copy_out(&mut pagetree, sp, 6usize).map_err(|_| Errno::E2BIG)?;
        // envp terminator and environment pointers in reverse
        sp -= word_size;
        copy_out(&mut pagetree, sp, 0usize).map_err(|_| Errno::E2BIG)?;
        for &env_ptr in env_ptrs.iter().rev() {
            sp -= word_size;
            copy_out(&mut pagetree, sp, env_ptr).map_err(|_| Errno::E2BIG)?;
        }
        // argv terminator
        sp -= word_size;
        copy_out(&mut pagetree, sp, 0usize).map_err(|_| Errno::E2BIG)?;
        // argv pointers in reverse
        for &a_ptr in arg_ptrs.iter().rev() {
            sp -= word_size;
            copy_out(&mut pagetree, sp, a_ptr).map_err(|_| Errno::E2BIG)?;
        }
        // and argc
        sp -= word_size;
        copy_out(&mut pagetree, sp, argc).map_err(|_| Errno::E2BIG)?;

        // clean old ipc submissions
        if !self.ipc.outbox.is_empty() {
            let mut kernel = KERNEL.get().unwrap().lock();
            ipc::transport::sender::cancel_outbox(&mut kernel, self);
        }
        self.pagetable = pagetree;
        self.pagetable.heap_base = heap_base;
        self.pagetable.prog_break = heap_base;

        self.fds.close_on_exec();

        for action in &mut self.signal_actions {
            if action.handler != signals::SIG_DFL && action.handler != signals::SIG_IGN {
                *action = signals::SigAction::default();
            }
        }

        *self.trapframe = Trapframe::default();
        self.trapframe.sp = sp;

        self.trapframe.a0 = 0;
        self.trapframe.a1 = 0;

        self.trapframe.epc = entry;

        Ok(())
    }

    pub fn fault_exit(&mut self, signal: u32, cause: usize, addr: usize, pc: usize) -> ! {
        log::error!(
            "user fault: pid={:?} cause={:#x} addr={:#x} pc={:#x} signal={}",
            self.pid, cause, addr, pc, signal
        );
        self.term_signal = Some(signal);
        self.kexit(0);
    }

    pub fn kexit(&mut self, xstatus: u32) -> ! {
        if self.pid == Some(INIT_PID) {
            panic!("init exit");
        }

        {
            let mut kernel = KERNEL.get().unwrap().lock();
            ipc::transport::sender::cancel_call(&mut kernel, self);
            ipc::transport::sender::cancel_outbox(&mut kernel, self);
        }

        // Close before taking exit locks
        // pipe endpoint drops wake peers
        self.fds = fd::FdTable::new();
        {
            let lock = IntMutex::new(());
            let guard = lock.lock();
            // giveup childer to init
            KERNEL.get().unwrap().lock().reparent(self.pid);

            // wakeup parent
            KERNEL.get().unwrap().lock().wakeup(self.parent, true);

            unsafe { self.lock.lock_manual() };

            self.xstatus = xstatus;
            self.state = ProcState::Zombie;
            drop(guard);
        }

        unsafe { sched(&mut self.context) };
        panic!("cordyceps")
    }

    pub fn kwait(&mut self, nohang: bool) -> Result<Option<(usize, u32, Option<u32>)>, Errno> {
        loop {
            if signals::has_unblocked_pending(self) {
                return Err(Errno::EINTR);
            }
            let parent_pid = self.pid;
            let mut has_kids = false;
            let mut zombie_pid = None;
            let mut zombie_xstatus = 0;
            let mut zombie_signal = None;
            let mut parent_locked_for_sleep = false;

            {
                // FIX: Hold one kernel lock across child scan and sleep-state publication
                // so wakeup cannot race between "no zombie found" and "go to sleep".
                let mut kernel = KERNEL.get().unwrap().lock();
                let table = &mut kernel.process_table;

                for proc in table.iter_mut() {
                    if proc.parent == parent_pid {
                        unsafe { proc.lock.lock_manual() };
                        has_kids = true;
                        if proc.state == ProcState::Zombie {
                            zombie_xstatus = proc.xstatus;
                            zombie_signal = proc.term_signal;
                            zombie_pid = proc.pid;
                            proc.free().unwrap();
                            unsafe { proc.lock.unlock_manual() };
                            break;
                        }
                        unsafe { proc.lock.unlock_manual() };
                    }
                }

                if zombie_pid.is_none() && has_kids && !nohang {
                    let parent = table
                        .iter_mut()
                        .find(|proc| proc.pid == parent_pid)
                        .expect("waiting process missing from process table");
                    unsafe { parent.lock.lock_manual() };
                    parent.sleep_channel = parent_pid;
                    parent.state = ProcState::Sleeping;
                    parent_locked_for_sleep = true;
                }
            }

            if let Some(pid) = zombie_pid {
                return Ok(Some((pid, zombie_xstatus, zombie_signal)));
            }

            if !has_kids {
                return Err(Errno::ECHILD);
            }

            if nohang {
                return Ok(None);
            }

            if parent_locked_for_sleep {
                unsafe { sched(&mut self.context) };
                self.sleep_channel = None;
                unsafe { self.lock.unlock_manual() };
            }
        }
    }
}

fn elf_flags_to_pte(elf_flags: u32) -> usize {
    let mut pte = 0;

    if elf_flags & elf::PF_R != 0 {
        pte |= PTE_R;
    }

    if elf_flags & elf::PF_W != 0 {
        pte |= PTE_W;
    }

    if elf_flags & elf::PF_X != 0 {
        pte |= PTE_X;
    }

    pte
}

#[unsafe(naked)]
unsafe extern "C" fn switch(from: &mut Context, to: &mut Context) {
    naked_asm!(
        "
        sw ra, 0(a0)
        sw sp, 4(a0)
        sw s0, 8(a0)
        sw s1, 12(a0)
        sw s2, 16(a0)
        sw s3, 20(a0)
        sw s4, 24(a0)
        sw s5, 28(a0)
        sw s6, 32(a0)
        sw s7, 36(a0)
        sw s8, 40(a0)
        sw s9, 44(a0)
        sw s10, 48(a0)
        sw s11, 52(a0)

        lw ra, 0(a1)
        lw sp, 4(a1)
        lw s0, 8(a1)
        lw s1, 12(a1)
        lw s2, 16(a1)
        lw s3, 20(a1)
        lw s4, 24(a1)
        lw s5, 28(a1)
        lw s6, 32(a1)
        lw s7, 36(a1)
        lw s8, 40(a1)
        lw s9, 44(a1)
        lw s10, 48(a1)
        lw s11, 52(a1)
        
        ret
        "
    );
}

unsafe fn sched(context: &mut Context) {
    unsafe {
        if interrupt_read() {
            panic!("sched with interrupts enabled ")
        }

        if (crate::CPU).interrupt_off_stack != 1 {
            panic!("sched locks {}", (crate::CPU).interrupt_off_stack)
        }
        if (*crate::CPU.current).state == ProcState::Running {
            panic!("sched running")
        }

        let interrupt_prev_state = (crate::CPU).interrupt_prev_state;
        switch(context, &mut (crate::CPU).context);
        (crate::CPU).interrupt_prev_state = interrupt_prev_state;
    }
}

pub fn scheduler() -> ! {
    loop {
        // print!("scheduler: ");

        let mut found = ptr::null_mut();
        unsafe {
            interrupt_on();
        }
        uart::poll::service();
        blk_poll::service();
        unsafe {
            interrupt_off();
        }
        {
            let mut kernel = crate::KERNEL.get().unwrap().lock();
            let table = &mut kernel.process_table;
            let mut order: Vec<usize> = (0..table.len()).collect();

            order.sort_by_key(|&i| table[i].quants);

            for i in order {
                let proc = &mut table[i];

                unsafe { proc.lock.lock_manual() };
                if proc.state == ProcState::Runnable {
                    proc.state = ProcState::Running;
                    found = proc as *mut Process;

                    break;
                }
                unsafe { proc.lock.unlock_manual() };
            }
        }

        if !found.is_null() {
            unsafe {
                (*found).quants += 1;
                crate::CPU.current = found;
                // println!("switching to process {:?}", (*found).pid);
                switch(&mut crate::CPU.context, &mut (*found).context);
                crate::CPU.current = ptr::null_mut();
                (*found).lock.unlock_manual();
            }
        } else {
            // println!("no processes found");
            unsafe {
                interrupt_on();
                asm!("wfi");
            }
        }
    }
}

// allocproc sets this as ra for new processes
pub fn forkret() {
    let proc = unsafe { &mut (*crate::CPU.current) };

    unsafe { proc.lock.unlock_manual() };

    return_to_user(proc)
}

/// Shared final transition for forked processes and scheduled init startup.
pub fn return_to_user(proc: &mut Process) -> ! {
    prepare_return(proc);
    let satp = proc.pagetable.get_satp().into();
    // NOTE: userret is in 2 places, in kernel text and also mapped into
    // high address in TRAMPOLINE, we need to call it through TRAMPOLINE address.
    let userret_addr = userret as *const () as usize;
    let trampoline = unsafe { &_trampoline as *const usize as usize };
    let userret_off = userret_addr - trampoline;
    let trampoline_userret: fn(usize) -> ! = unsafe { transmute(TRAMPOLINE + userret_off) };
    trampoline_userret(satp)
}

// prepares for return to userspace
pub fn prepare_return(proc: &mut Process) {
    unsafe {
        interrupt_off();
    }

    let trampoline = unsafe { &_trampoline as *const usize as usize };
    let uservec_addr = uservec as *const () as usize;
    let uservec_off = uservec_addr - trampoline;
    unsafe { write_csr!(stvec, TRAMPOLINE + uservec_off) };
    // print!("uservec: 0x{:x}\n", TRAMPOLINE + uservec_off);

    // Needed for next trap into kernel
    proc.trapframe.kernel_satp = unsafe { read_csr!(satp) };
    proc.trapframe.kernel_sp = proc.kstack + KERNEL_STACK_PAGES * PAGESIZE;
    proc.trapframe.trap_handler = usertrap as *const () as usize;
    proc.trapframe.hartid = 0;

    // previous mode to user
    let mut sstatus = unsafe { read_csr!(sstatus) as u32 };
    sstatus &= !SSTATUS_SPP;
    sstatus |= SSTATUS_SPIE;
    unsafe { write_csr!(sstatus, sstatus) };

    unsafe { write_csr!(sepc, proc.trapframe.epc) };
}
