#pagebreak()

= Introduction

== Purpose and Scope

#pagebreak()

= RISC-V

== RV64
/*
What is riscv, rv32 and rv64, extensions (IMA)
the 32 general purpose registers
calling convention, caller and callee saved registers
*/

== Privilege modes
/*
- M mode (OpenSBI)
- S mode (kernel)
- U mode

csr, which available in what mode, what they do

Exceptions and interrupts
ecall instuction
stvec, sepc, scause, stval and sret.
What processor does on trap
*/

== Sv32

== Target Platform: QEMU virt
/*
overview of qemu riscv 
*/

#pagebreak()

= Kernel Basics

== Boot sequence
/*
kernel linker script, what happens after entry until code reaches rust kernel main
*/

== Memory Allocation
/*
memory map, free ram for allocation

Allocator implementation
*/

== Virtual Memory
/*
virtual memory implemetation and mappings
*/

== Processes and ELF
/*
- process table
- process struct (states)
- elf structure
- exec call, and musl stack
- wait syscall
- exit
*/

== Trap Handling

== Scheduling
/*
- scheduler context
- process switching
- scheduling algorithm
*/

== Linux Syscall Compatibility
/*
- why use linux compatible syscalls and musl
- syscall convention
- implemented syscalls
- note about additional ipc custom syscalls
*/

== Signals
/*
- signal delivery, masking
- interrupts, sesson, process group and job control
*/

== Files and I/O
/*
- file descriptor table, fileopts trait (VFS)
- paths, working directory, /dev and /proc, pipes and poll
*/

== BusyBox
/*
- why use busybox (and what it is)
- static musl compilation
- the init system pid1, how it's loaded (from fs)
*/

#pagebreak()

= Microkernel

== Kernel Models
/*
* drivers, modules
* describe the differences between monolithic and micro kernel
*/
#include "microkernel/kernel_models.typ"

== Architecture
/*
* Why partial impementation, what it allows.
* Kernel owns: scheduling, vm, process, vfs, ext4
* servers: tty, uart, blk
* 
* how we can use normal muls as clib
* the microkernel is transparent for userspace
* 
* read/write syscall to stdio, path to uart via tty
*/

#include "microkernel/architecture.typ"

== IPC and request life cycle
/*
* process ipc inbox
* blocking and async calls/sends
* payload transfer (copying buffers)
* cancelation and process exit
*/

== Servers
/*
* server binaries are linked into kernel
* they are exec before init, and init is loaded with blk server
* device ports mapped into them
*/

== TTY and UART
/*
uart read bytes, tty handles line dispipline raw/cooked mode
buferinf, echo, process groups
keystroke path from uart to busybox shell (and other way around)
*/

== BLK and VirtIO
/*
virtio overview, mmio transport, dma
how this server works and differs from uart (mmio)
*/

== Root Filesystem
/*
the rw fs mounted as / 
init (pid 1) scheduled before mounting
the ext4_rs crate
*/

= Conclusion
