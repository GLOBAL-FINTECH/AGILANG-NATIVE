/* Hardware access for kernels and the programs they load. These operations
 * only exist in freestanding x86-64 builds (-DAGI_FREESTANDING). An ordinary
 * hosted program that calls one stops with an error instead of touching
 * memory or ports, so the builtins add no raw pointers to normal AGILANG. */
#if defined(AGI_FREESTANDING) && defined(__x86_64__)
#define AGI_HW_PORT(bits, ctype, suffix, reg) \
static inline int64_t agi_io_hw_in##bits(int64_t port) { \
    ctype v; \
    __asm__ volatile("in" suffix " %w1, %" reg "0" : "=a"(v) : "Nd"((uint16_t)port)); \
    return (int64_t)v; \
} \
static inline void agi_io_hw_out##bits(int64_t port, int64_t value) { \
    __asm__ volatile("out" suffix " %" reg "0, %w1" : : "a"((ctype)value), "Nd"((uint16_t)port)); \
}
AGI_HW_PORT(8, uint8_t, "b", "b")
AGI_HW_PORT(16, uint16_t, "w", "w")
AGI_HW_PORT(32, uint32_t, "l", "k")
#undef AGI_HW_PORT
/* The barrier keeps GCC from assuming anything about the numeric address. */
static inline uintptr_t agi_hw_address(int64_t addr) {
    uintptr_t p = (uintptr_t)addr;
    __asm__("" : "+r"(p));
    return p;
}
#define AGI_HW_MEMORY(bits) \
typedef uint##bits##_t __attribute__((may_alias, aligned(1))) agi_hw_u##bits; \
static inline int64_t agi_io_hw_read##bits(int64_t addr) { \
    return (int64_t)*(volatile agi_hw_u##bits *)agi_hw_address(addr); \
} \
static inline void agi_io_hw_write##bits(int64_t addr, int64_t value) { \
    *(volatile agi_hw_u##bits *)agi_hw_address(addr) = (uint##bits##_t)value; \
}
AGI_HW_MEMORY(8)
AGI_HW_MEMORY(16)
AGI_HW_MEMORY(32)
AGI_HW_MEMORY(64)
#undef AGI_HW_MEMORY
/* Disable interrupts and return the previous flags for hw_irq_restore. */
static inline int64_t agi_io_hw_irq_save(void) {
    uint64_t flags;
    __asm__ volatile("pushfq; popq %0; cli" : "=r"(flags) : : "memory");
    return (int64_t)flags;
}
static inline void agi_io_hw_irq_restore(int64_t flags) {
    __asm__ volatile("" : : : "memory");
    if (flags & 512) __asm__ volatile("sti" : : : "memory");
}
/* Enable interrupts and sleep until one arrives, without a gap between. */
static inline void agi_io_hw_wait(void) { __asm__ volatile("sti; hlt" : : : "memory"); }
static inline void agi_io_hw_stop(void) { for (;;) __asm__ volatile("cli; hlt"); }
/* Software interrupt 129: ask the kernel scheduler to pick another task. */
static inline void agi_io_hw_yield(void) { __asm__ volatile("int $129" : : : "memory"); }
static inline int64_t agi_io_hw_read_cr2(void) {
    uint64_t v;
    __asm__ volatile("mov %%cr2, %0" : "=r"(v));
    return (int64_t)v;
}
static inline void agi_io_hw_write_cr3(int64_t v) {
    __asm__ volatile("mov %0, %%cr3" : : "r"((uint64_t)v) : "memory");
}
static inline void agi_io_hw_invlpg(int64_t addr) {
    __asm__ volatile("invlpg (%0)" : : "r"((uint64_t)addr) : "memory");
}
#define agi_io_hw_fn_addr(fn) ((int64_t)(uintptr_t)(fn))
#define agi_io_hw_str_addr(text) ((int64_t)(uintptr_t)(text))
#else
static int64_t agi_hw_denied(void) {
    fputs("AGILANG native error: hw_ builtins need a freestanding x86-64 build\n", stderr);
    exit(2);
    return 0;
}
#define agi_io_hw_in8(p) ((void)(p), agi_hw_denied())
#define agi_io_hw_in16(p) ((void)(p), agi_hw_denied())
#define agi_io_hw_in32(p) ((void)(p), agi_hw_denied())
#define agi_io_hw_out8(p, v) ((void)(p), (void)(v), (void)agi_hw_denied())
#define agi_io_hw_out16(p, v) ((void)(p), (void)(v), (void)agi_hw_denied())
#define agi_io_hw_out32(p, v) ((void)(p), (void)(v), (void)agi_hw_denied())
#define agi_io_hw_read8(p) ((void)(p), agi_hw_denied())
#define agi_io_hw_read16(p) ((void)(p), agi_hw_denied())
#define agi_io_hw_read32(p) ((void)(p), agi_hw_denied())
#define agi_io_hw_read64(p) ((void)(p), agi_hw_denied())
#define agi_io_hw_write8(p, v) ((void)(p), (void)(v), (void)agi_hw_denied())
#define agi_io_hw_write16(p, v) ((void)(p), (void)(v), (void)agi_hw_denied())
#define agi_io_hw_write32(p, v) ((void)(p), (void)(v), (void)agi_hw_denied())
#define agi_io_hw_write64(p, v) ((void)(p), (void)(v), (void)agi_hw_denied())
#define agi_io_hw_move32(p, v) ((void)(p), (void)(v), (void)agi_hw_denied())
#define agi_io_hw_move64(p, v) ((void)(p), (void)(v), (void)agi_hw_denied())
#define agi_io_hw_irq_save() agi_hw_denied()
#define agi_io_hw_irq_restore(v) ((void)(v), (void)agi_hw_denied())
#define agi_io_hw_wait() ((void)agi_hw_denied())
#define agi_io_hw_stop() ((void)agi_hw_denied())
#define agi_io_hw_yield() ((void)agi_hw_denied())
#define agi_io_hw_read_cr2() agi_hw_denied()
#define agi_io_hw_write_cr3(v) ((void)(v), (void)agi_hw_denied())
#define agi_io_hw_invlpg(v) ((void)(v), (void)agi_hw_denied())
#define agi_io_hw_fn_addr(fn) ((void)(fn), agi_hw_denied())
#define agi_io_hw_str_addr(text) ((void)(text), agi_hw_denied())
#endif
