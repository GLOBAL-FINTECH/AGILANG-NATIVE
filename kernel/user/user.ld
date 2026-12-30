/* Programs run at 512 GiB in an address space of their own. */
ENTRY(user_start)
SECTIONS {
    . = 0x8000000000;
    .text : { KEEP(*(.header)) *(.text .text.*) }
    . = ALIGN(4096);
    user_text_end = .;
    .rodata : { *(.rodata .rodata.*) }
    . = ALIGN(4096);
    user_rodata_end = .;
    .tdata : ALIGN(16) { user_tls = .; *(.tdata .tdata.*) }
    .tbss : { *(.tbss .tbss.*) }
    user_tls_file = SIZEOF(.tdata);
    user_tls_size = ALIGN(ADDR(.tbss) + SIZEOF(.tbss) - ADDR(.tdata), 16);
    .data : ALIGN(16) { *(.data .data.*) *(.got .got.*) }
    . = ALIGN(16);
    user_file_end = .;
    .bss : ALIGN(16) { *(.bss .bss.* COMMON) }
    user_end = .;
    ASSERT(user_tls_size <= 192, "thread-local storage exceeds its block")
    /DISCARD/ : { *(.comment) *(.eh_frame*) *(.note*) }
}
