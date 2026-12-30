/* Only emitted for programs using the native arena intrinsics. */
#ifdef AGILANG_KERNEL
extern volatile uint8_t arena_start[];
extern volatile uint8_t arena_end[];
#define AGI_ARENA_BYTES arena_start
#define AGI_ARENA_BASE ((uintptr_t)arena_start)
#define AGI_ARENA_SIZE ((uintptr_t)arena_end - AGI_ARENA_BASE)
#else
/* Hosted tests use synthetic addresses, never process addresses. */
static volatile uint8_t agi_host_pages[64 * 4096];
#define AGI_ARENA_BYTES agi_host_pages
#define AGI_ARENA_BASE UINT64_C(2097152)
#define AGI_ARENA_SIZE sizeof(agi_host_pages)
#endif

static int64_t agi_arena_read_u8(int64_t address) {
    uint64_t offset = (uint64_t)address - AGI_ARENA_BASE;
    if (offset >= AGI_ARENA_SIZE) return -1;
    return AGI_ARENA_BYTES[offset];
}

static bool agi_arena_write_u8(int64_t address, int64_t value) {
    uint64_t offset = (uint64_t)address - AGI_ARENA_BASE;
    if (offset >= AGI_ARENA_SIZE || (uint64_t)value > 255) return false;
    AGI_ARENA_BYTES[offset] = (uint8_t)value;
    return true;
}

