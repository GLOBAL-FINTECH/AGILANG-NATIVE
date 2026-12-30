/* Hardware access exists only in kernels and their programs, which the native
 * backend builds. A program compiled through C stops with an error instead of
 * touching memory or ports. */
static int64_t agi_hw_denied(void) {
    fputs("AGILANG native error: hw_ builtins work only in kernels; build with --target x86_64-kernel\n", stderr);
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
