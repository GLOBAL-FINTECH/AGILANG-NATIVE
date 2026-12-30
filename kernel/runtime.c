/* The part of C's library that compiled AGILANG calls: memory, text, decimal
 * formatting and time. Built twice, for the kernel and (AGI_USER) programs.
 * Uses compiler headers and declarations only; nothing links to a host libc. */
#include <stdarg.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <time.h>

typedef struct _IO_FILE FILE;
FILE *stderr, *stdout, *stdin;
static int errno_value;
int *__errno_location(void) { return &errno_value; }

#ifdef AGI_USER
static int64_t system_call(int64_t number, int64_t a, int64_t b) {
    __asm__ volatile("int $128" : "+a"(number) : "D"(a), "S"(b) : "memory");
    return number;
}
static uint64_t lock(void) { return 0; }
static void unlock(uint64_t flags) { (void)flags; }
void exit(int code) { for (;;) system_call(2, code, 0); }
static void sleep_for(int64_t ms) { system_call(3, ms, 0); }
static int64_t uptime(void) { return system_call(4, 0, 0); }
#define HEAP_BYTES (256 * 1024)
#else
extern void kernel_print_agi(int64_t text);
extern void kernel_abort_agi(int64_t code);
extern void kernel_sleep_agi(int64_t ms);
extern int64_t kernel_uptime_ms_agi(void);
static uint64_t lock(void) {
    uint64_t flags;
    __asm__ volatile("pushfq; popq %0; cli" : "=r"(flags) : : "memory");
    return flags;
}
static void unlock(uint64_t flags) {
    if (flags & 512) __asm__ volatile("sti" : : : "memory");
}
void exit(int code) { for (;;) kernel_abort_agi(code); }
static void sleep_for(int64_t ms) { kernel_sleep_agi(ms); }
static int64_t uptime(void) { return kernel_uptime_ms_agi(); }
#define HEAP_BYTES (512 * 1024)
#endif
void abort(void) { exit(134); }

void *memcpy(void *restrict d, const void *restrict s, size_t n) {
    void *out = d;
    __asm__ volatile("rep movsb" : "+D"(d), "+S"(s), "+c"(n) : : "memory");
    return out;
}
void *memset(void *d, int c, size_t n) {
    void *out = d;
    __asm__ volatile("rep stosb" : "+D"(d), "+c"(n) : "a"(c) : "memory");
    return out;
}
void *memmove(void *d, const void *s, size_t n) {
    if ((uintptr_t)d - (uintptr_t)s >= n) return memcpy(d, s, n);
    volatile unsigned char *out = d;
    const unsigned char *in = s;
    while (n--) out[n] = in[n];
    return d;
}
int memcmp(const void *a, const void *b, size_t n) {
    const unsigned char *x = a, *y = b;
    for (; n; n--, x++, y++) if (*x != *y) return *x - *y;
    return 0;
}
size_t strlen(const char *s) {
    const volatile char *p = s;
    while (*p) p++;
    return (size_t)((const char *)p - s);
}
int strcmp(const char *a, const char *b) {
    while (*a && *a == *b) a++, b++;
    return (unsigned char)*a - (unsigned char)*b;
}

void agi_print(const char *text) {
#ifdef AGI_USER
    system_call(1, (int64_t)(uintptr_t)text, (int64_t)strlen(text));
#else
    kernel_print_agi((int64_t)(uintptr_t)text);
#endif
}

/* First-fit heap over a fixed array. Blocks are kept in address order and
 * free neighbours merge, so a long-running task does not fragment it. */
typedef struct block {
    size_t size;
    struct block *next;
    uint64_t used, mark;
} block;
#define MARK UINT64_C(0x4147494845415031)
static _Alignas(16) unsigned char heap[HEAP_BYTES];
static bool heap_ready;
void *malloc(size_t n) {
    if (n > HEAP_BYTES) return NULL;
    n = (n + 15) & ~(size_t)15;
    if (!n) n = 16;
    uint64_t flags = lock();
    block *b = (block *)heap;
    if (!heap_ready) {
        *b = (block){HEAP_BYTES - sizeof(block), NULL, 0, MARK};
        heap_ready = true;
    }
    for (; b; b = b->next) {
        if (b->mark != MARK) abort();
        if (b->used || b->size < n) continue;
        if (b->size - n > sizeof(block) + 16) {
            block *rest = (block *)((unsigned char *)(b + 1) + n);
            *rest = (block){b->size - n - sizeof(block), b->next, 0, MARK};
            b->size = n;
            b->next = rest;
        }
        b->used = 1;
        break;
    }
    unlock(flags);
    return b ? b + 1 : NULL;
}
void free(void *p) {
    if (!p) return;
    block *gone = (block *)p - 1;
    if (gone->mark != MARK || !gone->used) abort();
    uint64_t flags = lock();
    gone->used = 0;
    for (block *b = (block *)heap; b; b = b->next)
        while (!b->used && b->next && !b->next->used) {
            block *next = b->next;
            b->size += sizeof(block) + next->size;
            b->next = next->next;
            next->mark = 0;
        }
    unlock(flags);
}
void *calloc(size_t a, size_t b) {
    size_t n;
    if (__builtin_mul_overflow(a, b, &n)) return NULL;
    void *p = malloc(n);
    if (p) memset(p, 0, n);
    return p;
}
void *realloc(void *p, size_t n) {
    if (!p) return malloc(n);
    size_t old = ((block *)p - 1)->size;
    if (n <= old) return p;
    void *q = malloc(n);
    if (q) { memcpy(q, p, old); free(p); }
    return q;
}

double sqrt(double x) { __asm__("sqrtsd %0, %0" : "+x"(x)); return x; }
double fabs(double x) { return x < 0 ? -x : x == 0 ? 0 : x; }
double floor(double x) {
    if (!(x > -4503599627370496.0 && x < 4503599627370496.0)) return x;
    double t = (double)(int64_t)x;
    return t > x ? t - 1 : t;
}
double ceil(double x) { return -floor(-x); }

/* Exact binary to decimal: m * 2^e is an integer, or m * 5^k / 10^k. */
typedef struct { char *out; size_t room, length; } text;
static void put(text *t, char c) {
    if (t->length + 1 < t->room) t->out[t->length] = c;
    t->length++;
}
static void put_unsigned(text *t, uint64_t v) {
    char digits[20];
    int n = 0;
    do digits[n++] = (char)('0' + v % 10); while (v /= 10);
    while (n) put(t, digits[--n]);
}
static void put_double(text *t, double value, int precision) {
    union { double d; uint64_t u; } bits = {value};
    if (bits.u >> 63) put(t, '-');
    int exponent = (int)(bits.u >> 52 & 2047);
    uint64_t m = bits.u & ((UINT64_C(1) << 52) - 1);
    if (exponent == 2047) {
        for (const char *s = m ? "nan" : "inf"; *s; s++) put(t, *s);
        return;
    }
    if (exponent) m |= UINT64_C(1) << 52; else exponent = 1;
    if (!m) { put(t, '0'); return; }
    int shift = exponent - 1075;
    uint32_t limb[90] = {0};
    int used = 0;
    for (; m; m /= 1000000000) limb[used++] = (uint32_t)(m % 1000000000);
    int steps = shift < 0 ? -shift : shift;
    uint32_t factor = shift < 0 ? 5 : 2;
    for (int i = 0; i < steps; i++) {
        uint64_t carry = 0;
        for (int k = 0; k < used; k++) {
            carry += (uint64_t)limb[k] * factor;
            limb[k] = (uint32_t)(carry % 1000000000);
            carry /= 1000000000;
        }
        if (carry) limb[used++] = (uint32_t)carry;
    }
    char digit[820];
    int count = 0;
    for (int k = used - 1; k >= 0; k--) {
        uint32_t scale = 100000000;
        for (; scale; scale /= 10) {
            int d = (int)(limb[k] / scale % 10);
            if (count || d) digit[count++] = (char)d;
        }
    }
    int power = count - 1 - (shift < 0 ? steps : 0); /* of the first digit */
    if (precision < 1) precision = 1;
    if (count > precision) {
        bool tail = false;
        for (int i = precision + 1; i < count; i++) tail |= digit[i] != 0;
        int next = digit[precision];
        bool up = next > 5 || (next == 5 && (tail || (digit[precision - 1] & 1)));
        count = precision;
        for (int i = count - 1; up && i >= 0; i--) {
            up = digit[i] == 9;
            digit[i] = up ? 0 : digit[i] + 1;
        }
        if (up) { digit[0] = 1; power++; }
    }
    while (count > 1 && !digit[count - 1]) count--;
    if (power < -4 || power >= precision) {
        put(t, (char)('0' + digit[0]));
        if (count > 1) put(t, '.');
        for (int i = 1; i < count; i++) put(t, (char)('0' + digit[i]));
        put(t, 'e');
        put(t, power < 0 ? '-' : '+');
        unsigned size = (unsigned)(power < 0 ? -power : power);
        if (size < 10) put(t, '0');
        put_unsigned(t, size);
        return;
    }
    if (power < 0) {
        put(t, '0'); put(t, '.');
        for (int i = -1; i > power; i--) put(t, '0');
    }
    for (int i = 0; i < count || i <= power; i++) {
        put(t, i < count ? (char)('0' + digit[i]) : '0');
        if (i == power && i + 1 < count) put(t, '.');
    }
}
/* Conversions emitted by the compiler: %s %c %d %u %zu %lld %llu %.<n>g. */
static int format(char *out, size_t room, const char *f, va_list args) {
    text t = {out, room, 0};
    for (; *f; f++) {
        if (*f != '%') { put(&t, *f); continue; }
        int precision = 6, longs = 0;
        if (*++f == '.')
            for (precision = 0, f++; *f >= '0' && *f <= '9'; f++) precision = precision * 10 + *f - '0';
        for (; *f == 'l' || *f == 'z'; f++) longs++;
        if (*f == 'd' || *f == 'i') {
            int64_t v = longs ? va_arg(args, int64_t) : va_arg(args, int);
            if (v < 0) put(&t, '-');
            put_unsigned(&t, v < 0 ? 0 - (uint64_t)v : (uint64_t)v);
        } else if (*f == 'u') {
            put_unsigned(&t, longs ? va_arg(args, uint64_t) : va_arg(args, unsigned));
        } else if (*f == 'g') {
            put_double(&t, va_arg(args, double), precision);
        } else if (*f == 's') {
            for (const char *s = va_arg(args, const char *); *s; s++) put(&t, *s);
        } else if (*f == 'c') {
            put(&t, (char)va_arg(args, int));
        } else if (*f == '%') {
            put(&t, '%');
        } else {
            abort();
        }
    }
    if (room) out[t.length < room ? t.length : room - 1] = 0;
    return (int)t.length;
}
int snprintf(char *restrict out, size_t room, const char *restrict f, ...) {
    va_list args;
    va_start(args, f);
    int n = format(out, room, f, args);
    va_end(args);
    return n;
}
static void print_error(char *line) {
    size_t n = strlen(line);
    if (n && line[n - 1] == '\n') line[n - 1] = 0;
    agi_print(line);
}
int fprintf(FILE *restrict stream, const char *restrict f, ...) {
    (void)stream;
    char line[256];
    va_list args;
    va_start(args, f);
    int n = format(line, sizeof line, f, args);
    va_end(args);
    print_error(line);
    return n;
}
int fputs(const char *restrict s, FILE *restrict stream) {
    return fprintf(stream, "%s", s);
}
size_t fwrite(const void *restrict s, size_t size, size_t n, FILE *restrict stream) {
    fprintf(stream, "%s", (const char *)s);
    return size ? n : 0;
}

int nanosleep(const struct timespec *t, struct timespec *left) {
    /* Callers may pass the same object twice, so read before writing. */
    int64_t ms = (int64_t)t->tv_sec * 1000 + (t->tv_nsec + 999999) / 1000000;
    if (left) *left = (struct timespec){0};
    sleep_for(ms);
    return 0;
}
int clock_nanosleep(clockid_t clock, int flags, const struct timespec *t, struct timespec *left) {
    (void)clock;
    if (flags) abort();
    return nanosleep(t, left);
}
int clock_gettime(clockid_t clock, struct timespec *t) {
    (void)clock;
    int64_t ms = uptime();
    t->tv_sec = (time_t)(ms / 1000);
    t->tv_nsec = (long)(ms % 1000) * 1000000;
    return 0;
}
