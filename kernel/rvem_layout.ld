OUTPUT_ARCH("riscv")

ENTRY(_entry)

MEMORY {
    ram (rwx) : ORIGIN = 0x80200000, LENGTH = 62M
}

SECTIONS {
    .text : {
        *(.text.boot)
        *(.text .text.*)

        . = ALIGN(0x1000);

        PROVIDE(_trampoline = .);

        KEEP(*(.trampsec))

        . = ALIGN(0x1000);

        ASSERT(. - _trampoline >= 0x0, "trampoline empty");
        ASSERT(. - _trampoline == 0x1000, "trampoline too large");

        PROVIDE(etext = .);
    } > ram

    .rodata ALIGN(4096) : {
        *(.rodata*)
    } > ram

    .data ALIGN(4096) : {
        *(.data*)
    } > ram

    .bss (NOLOAD) : {
        *(.bss*)
        *(COMMON) // rust doesn't emit common symbols but it's harmless
        . = ALIGN(16);
    } > ram

    . = ALIGN(0x1000);

    .kernel_stack (NOLOAD) : {
        PROVIDE(_STACK_BOTTOM = .);
        . += 0x8000;
        PROVIDE(_STACK_PTR = .);
    } > ram

    . = ALIGN(0x1000);
    PROVIDE(ekernel = .);
}
