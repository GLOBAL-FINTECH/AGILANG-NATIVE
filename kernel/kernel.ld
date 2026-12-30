ENTRY(_start)
PHDRS {
    text PT_LOAD FLAGS(5);
    rodata PT_LOAD FLAGS(4);
    data PT_LOAD FLAGS(6);
    state PT_LOAD FLAGS(6);
    tls PT_TLS FLAGS(4);
}
SECTIONS {
    . = 1M;
    .text : { KEEP(*(.multiboot)) *(.text.boot) *(.text .text.*) } :text
    . = ALIGN(4096);
    text_end = .;
    .rodata : { *(.rodata .rodata.*) } :rodata
    . = ALIGN(4096);
    rodata_end = .;
    /* Thread-local initial values. Each task copies them below its FS base. */
    .tdata : ALIGN(16) { tls_start = .; *(.tdata .tdata.*) tls_file_end = .; } :data :tls
    .tbss : { *(.tbss .tbss.*) } :data :tls
    tls_file_size = SIZEOF(.tdata);
    tls_size = ALIGN(ADDR(.tbss) + SIZEOF(.tbss) - ADDR(.tdata), 16);
    .data : ALIGN(16) { *(.data .data.*) } :data
    .bss : ALIGN(4096) { *(.bss .bss.* COMMON) } :data
    ASSERT(. <= 2M, "kernel overlaps its state area")
    ASSERT(tls_size <= 192, "thread-local storage exceeds the reserved blocks")
    /* Fixed address: kernel.agi reaches its tables through state_base(). */
    .state 2M (NOLOAD) : { . += 384K; } :state
    kernel_image_end = .;
    /DISCARD/ : { *(.comment) *(.eh_frame*) *(.note*) }
}
