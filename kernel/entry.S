/* Multiboot 1, PC BIOS, x86-64 CPU. The loader zeroes the ELF BSS. */
.section .multiboot,"a"
.balign 4
.long 0x1badb002, 3, -(0x1badb002 + 3)

.section .text.boot,"ax"
.code32
.global _start
_start:
    cli
    cld
    mov %eax, %edi
    xor %esi, %esi
    xor %ebp, %ebp
    cmp $0x2badb002, %eax
    jne 1f
    mov (%ebx), %esi
    test $1, %esi
    jz 1f
    mov 8(%ebx), %ebp
1:
    /* Identity map the first GiB with 512 2-MiB entries. */
    mov $(pdpt + 3), %eax
    mov %eax, pml4
    mov $(pd + 3), %eax
    mov %eax, pdpt
    xor %ecx, %ecx
    mov $0x83, %eax
2:
    mov %eax, pd(,%ecx,8)
    add $0x200000, %eax
    inc %ecx
    cmp $512, %ecx
    jne 2b
    mov %cr4, %eax
    or $0x20, %eax
    mov %eax, %cr4
    mov $pml4, %eax
    mov %eax, %cr3
    mov $0xc0000080, %ecx
    rdmsr
    or $0x100, %eax
    wrmsr
    lgdt gdt_ptr
    mov %cr0, %eax
    or $0x80000001, %eax
    mov %eax, %cr0
    ljmp $8, $long_mode

.balign 8
gdt:
    .quad 0, 0x00af9a000000ffff, 0x00cf92000000ffff
gdt_ptr:
    .word 23
    .long gdt

.code64
long_mode:
    mov $16, %ax
    mov %ax, %ds
    mov %ax, %es
    mov %ax, %ss
    lea stack_top(%rip), %rsp
    /* Initialize COM1 at 115200 baud, 8N1. */
    mov $0x3f9, %dx
    xor %eax, %eax
    out %al, %dx
    mov $0x3fb, %dx
    mov $0x80, %al
    out %al, %dx
    mov $0x3f8, %dx
    mov $1, %al
    out %al, %dx
    inc %dx
    xor %eax, %eax
    out %al, %dx
    mov $0x3fb, %dx
    mov $3, %al
    out %al, %dx
    mov %edi, %edi
    mov %esi, %esi
    mov %ebp, %edx
    lea arena_start(%rip), %rcx
    lea arena_end(%rip), %r8
    call kernel_main_agi
    lea arena_start(%rip), %rcx
    cmp %rcx, %rax
    jne failed
    /* Exercise the AGILANG-allocated physical frame, including its last byte. */
    movb $0x5a, (%rax)
    movb $0xa5, 4095(%rax)
    cmpb $0x5a, (%rax)
    jne failed
    cmpb $0xa5, 4095(%rax)
    jne failed
    mov $0x10, %eax
    jmp finish
failed:
    mov $0x11, %eax
finish:
    /* QEMU test device exits with 33 for success, 35 for failure. */
    outl %eax, $0xf4
1:
    hlt
    jmp 1b

/* Hardware implementation of the compiler's print ABI. One VGA row per line. */
.global agi_print
agi_print:
    mov row(%rip), %eax
    imul $160, %eax, %eax
    lea 0xb8000(%rax), %r8
    mov $80, %r9d
1:
    movb (%rdi), %cl
    test %cl, %cl
    jz 2f
    movb %cl, (%r8)
    movb $0x0a, 1(%r8)
    call serial_byte
    inc %rdi
    add $2, %r8
    dec %r9d
    jne 1b
2:
    mov $13, %cl
    call serial_byte
    mov $10, %cl
    call serial_byte
    incl row(%rip)
    cmpl $25, row(%rip)
    jb 3f
    movl $0, row(%rip)
3:
    ret
serial_byte:
    mov $65536, %r10d
    mov $0x3fd, %dx
1:
    in %dx, %al
    test $32, %al
    jnz 2f
    dec %r10d
    jne 1b
    ret
2:
    mov $0x3f8, %dx
    mov %cl, %al
    out %al, %dx
    ret

.section .bss,"aw",@nobits
.balign 4096
pml4: .skip 4096
pdpt: .skip 4096
pd: .skip 4096
row: .skip 4
.balign 16
.skip 65536
stack_top:
.section .note.GNU-stack,"",@progbits
