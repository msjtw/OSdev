    .text
    .globl _start
_start:
    li a0, 10
    la a1, action
    li a2, 0
    li a3, 8
    li a7, 134
    ecall
    bnez a0, failed
    li a7, 81
    ecall
    li t0, -4
    bne a0, t0, failed
    la t0, handled
    lw t0, 0(t0)
    li t1, 1
    bne t0, t1, failed
    li a0, 0
    li a7, 93
    ecall
failed:
    li a0, 1
    li a7, 93
    ecall
    j failed
handler:
    la t0, handled
    li t1, 1
    sw t1, 0(t0)
    ret
restorer:
    li a7, 139
    ecall
    j failed
    .section .rodata
    .balign 4
action:
    .word handler, 0, restorer, 0, 0
    .section .bss
    .balign 4
handled:
    .word 0
