/* Header read and checked by process_create() in kernel.agi. */
.section .header,"ax"
.ascii "AGIAPP1\0"
.quad user_start, user_tp, user_text_end, user_rodata_end, user_end
.text
.global user_start
user_start:
    lea user_tp(%rip), %rdi
    mov %rdi, (%rdi)
    sub $user_tls_size, %rdi
    lea user_tls(%rip), %rsi
    mov $user_tls_file, %ecx
    rep movsb
    call main
    mov %eax, %edi
    call exit
.bss
.balign 64
    .skip 192
user_tp: .skip 64
.section .note.GNU-stack,"",@progbits
