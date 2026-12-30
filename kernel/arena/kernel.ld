ENTRY(_start)
SECTIONS {
    . = 1M;
    .multiboot : { KEEP(*(.multiboot)) }
    .text : { *(.text.boot) *(.text .text.*) }
    .rodata ALIGN(4096) : { *(.rodata .rodata.*) }
    .data ALIGN(4096) : { *(.data .data.*) }
    .bss ALIGN(4096) (NOLOAD) : {
        *(.bss .bss.* COMMON)
        . = ALIGN(4096);
        arena_start = .;
        . += 64 * 4096;
        arena_end = .;
    }
    /DISCARD/ : { *(.comment) *(.eh_frame*) *(.note*) }
    ASSERT(arena_end < 16M, "kernel exceeds low-memory budget")
}
