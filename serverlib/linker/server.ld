OUTPUT_ARCH("riscv")

ENTRY(_start)

ASSERT(SERVER_HEAP_SIZE > 0, "SERVER_HEAP_SIZE must be nonzero")
ASSERT((SERVER_HEAP_SIZE % 4096) == 0, "SERVER_HEAP_SIZE must be page-aligned")

MEMORY {
    user (rwx) : ORIGIN = 0x10000, LENGTH = 0x3fff0000
}

SECTIONS {
    .text : {
        KEEP(*(.text.entry))
        *(.text .text.*)
    } > user

    .rodata ALIGN(4096) : {
        *(.rodata*)
        *(.srodata*)
    } > user

    .data ALIGN(4096) : {
        PROVIDE(__server_global_pointer = . + 0x800);
        *(.data*)
        *(.sdata*)
    } > user

    .bss (NOLOAD) : {
        __server_bss_start = .;
        *(.bss*)
        *(.sbss*)
        *(COMMON) // rust doesn't emit common symbols but it's harmless
        __server_bss_end = .;
    } > user

    .server_heap ALIGN(4096) (NOLOAD) : {
        __server_heap_start = .;
        . += SERVER_HEAP_SIZE;
        __server_heap_end = .;
    } > user
    __server_image_end = .;
}
