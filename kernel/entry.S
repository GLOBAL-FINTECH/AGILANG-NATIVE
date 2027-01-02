/* AGI Kernel machine glue: boot, interrupt entry and exit, constant tables.
 * Policy and drivers live in kernel.agi. Multiboot 1, BIOS or UEFI GRUB. */
.set STATE, 0x200000          /* Must match state_base() in kernel.agi. */
.set FRAME_FX, 544            /* 512 fxsave + saved rsp + fs base, aligned. */

.section .multiboot,"a"
.balign 4
/* Page-align modules, require a memory map, ask for a 1024x768x32 screen. */
.set MB_FLAGS, 7
.long 0x1badb002, MB_FLAGS, -(0x1badb002 + MB_FLAGS)
.long 0, 0, 0, 0, 0
.long 0, 1024, 768, 32

.section .text.boot,"ax"
.code32
.global _start
_start:
    cli
    cld
    mov $boot_stack_top, %esp
    mov %eax, %edi
    mov %ebx, %esi
    /* The CPU must offer long mode and no-execute pages. */
    mov $0x80000000, %eax
    cpuid
    cmp $0x80000001, %eax
    jb unsupported
    mov $0x80000001, %eax
    cpuid
    and $0x20100000, %edx
    cmp $0x20100000, %edx
    jne unsupported
    /* Identity map 4 GiB with 2-MiB pages. kernel.agi replaces this map. */
    movl $(boot_pdpt + 3), boot_pml4
    mov $(boot_pd + 3), %eax
    xor %ecx, %ecx
1:  mov %eax, boot_pdpt(,%ecx,8)
    add $4096, %eax
    inc %ecx
    cmp $4, %ecx
    jne 1b
    xor %ecx, %ecx
    mov $0x83, %eax
2:  mov %eax, boot_pd(,%ecx,8)
    add $0x200000, %eax
    inc %ecx
    cmp $2048, %ecx
    jne 2b
    mov %cr4, %eax
    or $0x620, %eax           /* PAE, OSFXSR, OSXMMEXCPT */
    mov %eax, %cr4
    mov $boot_pml4, %eax
    mov %eax, %cr3
    mov $0xc0000080, %ecx     /* EFER: long mode and no-execute */
    rdmsr
    or $0x900, %eax
    wrmsr
    lgdt gdt_ptr
    mov %cr0, %eax
    and $~0x4, %eax           /* No x87 emulation. */
    or $0x80010023, %eax      /* PG, WP, NE, MP, PE */
    mov %eax, %cr0
    ljmp $8, $long_mode
unsupported:
    movl $0x4f434f4e, 0xb8000 /* "NO CPU" in VGA text memory */
    movl $0x4f434f20, 0xb8004
    movl $0x4f554f50, 0xb8008
3:  hlt
    jmp 3b

.code64
long_mode:
    mov $16, %ax
    mov %ax, %ds
    mov %ax, %es
    mov %ax, %ss
    xor %eax, %eax
    mov %ax, %fs
    mov %ax, %gs
    mov $boot_stack_top, %esp
    fninit
    push $0x1f80
    ldmxcsr (%rsp)
    add $8, %rsp

    /* Supervisor-mode execution and access prevention, where present. */
    mov %edi, %r12d
    mov %esi, %r13d
    xor %eax, %eax
    cpuid
    cmp $7, %eax
    jb 4f
    mov $7, %eax
    xor %ecx, %ecx
    cpuid
    mov %cr4, %rax
    bt $7, %ebx
    jnc 1f
    bts $20, %rax
1:  bt $20, %ebx
    jnc 2f
    bts $21, %rax
2:  mov %rax, %cr4
4:
    /* Task state segment: stack for double faults, no user port access. */
    lea tss(%rip), %rax
    lea fault_stack_top(%rip), %rcx
    mov %rcx, 36(%rax)
    movw $104, 102(%rax)
    lea gdt_tss(%rip), %rcx
    mov %ax, 2(%rcx)
    shr $16, %rax
    mov %al, 4(%rcx)
    mov %ah, 7(%rcx)
    mov $40, %ax
    ltr %ax

    /* 256 interrupt gates; vectors without a stub stay not-present. */
    lea stub_table(%rip), %rsi
    lea idt(%rip), %rdi
    xor %ecx, %ecx
1:  mov (%rsi,%rcx,8), %rax
    test %rax, %rax
    jz 2f
    mov %ax, (%rdi)
    movw $8, 2(%rdi)
    movw $0x8e00, 4(%rdi)
    shr $16, %rax
    mov %ax, 6(%rdi)
    shr $16, %rax
    mov %eax, 8(%rdi)
2:  add $16, %rdi
    inc %ecx
    cmp $130, %ecx
    jne 1b
    movb $1, idt + 8*16 + 4   /* Double fault runs on its own stack. */
    movb $0xee, idt + 128*16 + 5 /* System calls are allowed from ring 3. */
    lidt idt_ptr

    /* Thread-local storage for the boot task and for interrupt handlers. */
    mov $boot_tls_end, %edi
    call tls_init
    mov $irq_tls_end, %edi
    call tls_init
    mov $boot_tls_end, %eax
    call set_fs

    /* Hand linker addresses to kernel.agi through the state page. */
    mov $STATE, %ebx
    mov %r12, 0(%rbx)
    mov %r13, 8(%rbx)
    movq $text_end, 16(%rbx)
    movq $rodata_end, 24(%rbx)
    movq $boot_stack_guard, 32(%rbx)
    movq $tss, 40(%rbx)
    movq $tls_start, 48(%rbx)
    movq $tls_file_size, 56(%rbx)
    movq $tls_size, 64(%rbx)
    movq $app_table, 72(%rbx)
    movq $font8x16, 80(%rbx)
    movq $kernel_image_end, 88(%rbx)
    movq $task_trampoline, 96(%rbx)
    movq $language_logo, 104(%rbx)
    call kernel_main_agi
1:  cli
    hlt
    jmp 1b

/* rdi: thread pointer. Copy initial values below it, then the self pointer. */
tls_init:
    mov %rdi, %rdx
    mov %rdi, (%rdi)
    sub $tls_size, %rdi
    mov $tls_start, %esi
    mov $tls_file_size, %ecx
    rep movsb
    mov %rdx, %rdi
    ret
/* rax: new FS base. Clobbers rcx, rdx. */
set_fs:
    mov %rax, %rdx
    shr $32, %rdx
    mov $0xc0000100, %ecx
    wrmsr
    ret

.text
/* First code of a kernel task: rax = function, rdi = argument. */
task_trampoline:
    call *%rax
    mov %rax, %rdi
    call kernel_task_exit_agi
    ud2

/* Every interrupt saves the full CPU state on the current kernel stack and
 * calls kernel_interrupt(frame). It returns the frame to resume, which may
 * belong to another task: that is the whole context switch. */
interrupt_common:
    push %rax
    push %rbx
    push %rcx
    push %rdx
    push %rbp
    push %rsi
    push %rdi
    push %r8
    push %r9
    push %r10
    push %r11
    push %r12
    push %r13
    push %r14
    push %r15
    cld
    pushfq                    /* User code controls AC; keep SMAP effective. */
    andl $~0x40000, (%rsp)
    popfq
    mov %rsp, %rbx
    sub $FRAME_FX, %rsp
    and $-16, %rsp
    fxsave (%rsp)
    mov %rbx, 512(%rsp)
    mov $0xc0000100, %ecx
    rdmsr
    mov %eax, 520(%rsp)
    mov %edx, 524(%rsp)
    push $0x1f80
    ldmxcsr (%rsp)
    add $8, %rsp
    fninit
    mov $irq_tls_end, %eax
    call set_fs
    mov %rsp, %rdi
    call kernel_interrupt_agi
    mov %rax, %rsp
    mov 520(%rsp), %rax
    call set_fs
    fxrstor (%rsp)
    mov 512(%rsp), %rsp
    pop %r15
    pop %r14
    pop %r13
    pop %r12
    pop %r11
    pop %r10
    pop %r9
    pop %r8
    pop %rdi
    pop %rsi
    pop %rbp
    pop %rdx
    pop %rcx
    pop %rbx
    pop %rax
    add $16, %rsp
    iretq

.macro STUB n
stub_\n:
    .if (\n == 8) || (\n >= 10 && \n <= 14) || (\n == 17) || (\n == 21) || (\n == 29) || (\n == 30)
    .else
    push $0
    .endif
    push $\n
    jmp interrupt_common
.endm
.macro STUB_ADDR n
    .quad stub_\n
.endm
.altmacro
.macro EACH what, from, to
    .set i, \from
    .rept \to - \from + 1
    \what %i
    .set i, i + 1
    .endr
.endm
EACH STUB, 0, 47
EACH STUB, 128, 129

.section .rodata
.balign 8
stub_table:
    EACH STUB_ADDR, 0, 47
    .fill 80, 8, 0
    EACH STUB_ADDR, 128, 129
.noaltmacro

/* Programs: name (16 bytes), first byte, end. A zero name ends the table. */
app_table:
    .ascii "hello\0\0\0\0\0\0\0\0\0\0\0"
    .quad app_hello, app_hello_end
    .ascii "compute\0\0\0\0\0\0\0\0\0"
    .quad app_compute, app_compute_end
    .ascii "intruder\0\0\0\0\0\0\0\0"
    .quad app_intruder, app_intruder_end
    .quad 0, 0, 0, 0
.balign 16
app_hello: .incbin "build/user/hello.bin"
app_hello_end:
.balign 16
app_compute: .incbin "build/user/compute.bin"
app_compute_end:
.balign 16
app_intruder: .incbin "build/user/intruder.bin"
app_intruder_end:
.balign 4
language_logo: .incbin "logo.bgra"
.if (. - language_logo) != 16384
.error "expected a 64x64 BGRA logo"
.endif

.data
.balign 16
gdt:
    .quad 0
    .quad 0x00af9a000000ffff  /*  8: kernel code */
    .quad 0x00cf92000000ffff  /* 16: kernel data */
    .quad 0x00cff2000000ffff  /* 24: user data */
    .quad 0x00affa000000ffff  /* 32: user code */
gdt_tss:
    .quad 0x0000890000000067, 0 /* 40: task state */
gdt_ptr:
    .word gdt_ptr - gdt - 1
    .quad gdt
idt_ptr:
    .word 4095
    .quad idt

.section .bss,"aw",@nobits
.balign 4096
boot_pml4: .skip 4096
boot_pdpt: .skip 4096
boot_pd: .skip 16384
idt: .skip 4096
boot_stack_guard: .skip 4096  /* Unmapped, so an overflow faults. */
    .skip 32768
boot_stack_top:
    .skip 8192
fault_stack_top:
tss: .skip 112
.balign 64
    .skip 192
boot_tls_end: .skip 64
    .skip 192
irq_tls_end: .skip 64
.section .note.GNU-stack,"",@progbits
