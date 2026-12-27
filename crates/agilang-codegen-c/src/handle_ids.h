/* Process-wide generation numbers prevent ABA and cross-thread collisions.
 * All native handles are positive, opaque i64 values. Low seven bits are
 * reserved for an optional slot index; exhaustion fails instead of wrapping. */
#ifdef _MSC_VER
static volatile LONG64 agi_handle_generation;
static int64_t agi_next_handle(unsigned slot) {
    if (slot >= 128) return -1;
    LONG64 old = InterlockedCompareExchange64(&agi_handle_generation,0,0);
    for (;;) {
        if (old >= INT64_MAX/128-1) return -1;
        LONG64 seen = InterlockedCompareExchange64(&agi_handle_generation,old+1,old);
        if (seen == old) return (old+1)*128 + slot;
        old = seen;
    }
}
#else
#include <stdatomic.h>
static _Atomic int64_t agi_handle_generation;
static int64_t agi_next_handle(unsigned slot) {
    if (slot >= 128) return -1;
    int64_t old = atomic_load_explicit(&agi_handle_generation,memory_order_relaxed);
    for (;;) {
        if (old >= INT64_MAX/128-1) return -1;
        if (atomic_compare_exchange_weak_explicit(&agi_handle_generation,&old,old+1,
                                                 memory_order_relaxed,memory_order_relaxed))
            return (old+1)*128 + slot;
    }
}
#endif
