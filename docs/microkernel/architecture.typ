When desiigni this microkernel arcgitecture we wanted to maintain compatibility with Linux.
That is we still wanted to use unmodified Busybox compiled with riscv-linux-musl toolchain.
Problem with this approach is, processes have no idea that for expamle their read request will be handeld by other userspace process and not directly by kerenel and standard library calls from processes endend in syscalls ('ecall' instruction).
We also implemented most 
This lead to the 

