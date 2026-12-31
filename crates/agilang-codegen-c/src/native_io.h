/* Embedded once in standalone programs using the native I/O intrinsics.
 * Numeric lists use the current compiler ABI. Text is NUL-free UTF-8. */
#include <errno.h>
#include <time.h>
#ifdef _WIN32
#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef _WINSOCKAPI_
#define _WINSOCKAPI_ /* keeps the old winsock.h out, so that winsock2.h fits */
#endif
#include <windows.h>
#endif

static int agi_argc;
static char **agi_argv;
static bool agi_eof;

static void agi_io_fail(const char *operation) {
    agi_fail(operation);
}

static int64_t agi_io_to_i64(double x) {
    if (!isfinite(x) || x < -9223372036854775808.0 || x >= 9223372036854775808.0)
        agi_io_fail("to_i64: value outside i64 range");
    return (int64_t)x;
}
static double agi_io_to_f64(int64_t x) { return (double)x; }

static agi_list_f64 agi_io_list(size_t n) {
    agi_list_f64 xs = {0};
    if (n) {
        if (n > SIZE_MAX / sizeof(double)) agi_io_fail("list size overflow");
        xs.data = agi_num_alloc(n);
        if (!xs.data) agi_io_fail("out of memory");
        xs.length = xs.capacity = n;
        xs.owns_data = true;
    }
    return xs;
}

#include "file_cache.h"

static unsigned char agi_io_byte(double x) {
    if (!(x >= 0 && x <= 255) || x != (unsigned char)x)
        agi_io_fail("expected a byte from 0 to 255");
    return (unsigned char)x;
}

static void agi_io_validate(const unsigned char *p, size_t n) {
    for (size_t i = 0; i < n;) {
        unsigned c = p[i++];
        if (c && c < 128) continue;
        if (c < 0xc2 || c > 0xf4) agi_io_fail("invalid UTF-8 or embedded NUL");
        unsigned count = c < 0xe0 ? 1 : c < 0xf0 ? 2 : 3;
        if (n - i < count) agi_io_fail("truncated UTF-8");
        if ((c == 0xe0 && p[i] < 0xa0) || (c == 0xed && p[i] >= 0xa0) ||
            (c == 0xf0 && p[i] < 0x90) || (c == 0xf4 && p[i] >= 0x90))
            agi_io_fail("invalid Unicode scalar");
        while (count--) {
            if ((p[i++] & 0xc0) != 0x80) agi_io_fail("invalid UTF-8 continuation");
        }
    }
}

static int64_t agi_io_str_len_bytes(const char *s) { return (int64_t)strlen(s); }
static agi_list_f64 agi_io_str_bytes(const char *s) {
    size_t n = strlen(s);
    agi_io_validate((const unsigned char *)s, n);
    agi_list_f64 xs = agi_io_list(n);
    for (size_t i = 0; i < n; i++) xs.data[i] = (unsigned char)s[i];
    return xs;
}
static const char *agi_io_str_from_bytes(agi_list_f64 xs) {
    if (xs.length == SIZE_MAX) agi_io_fail("string size overflow");
    char *s = agi_str_alloc(xs.length + 1);
    if (!s) agi_io_fail("out of memory");
    for (size_t i = 0; i < xs.length; i++) s[i] = (char)agi_io_byte(xs.data[i]);
    agi_io_validate((const unsigned char *)s, xs.length);
    s[xs.length] = 0;
    return s;
}

static int64_t agi_io_arg_count(void) { return agi_argc; }
static const char *agi_io_arg(int64_t i) {
    if (i < 0 || i >= agi_argc) agi_io_fail("invalid argument index");
    return agi_argv[i];
}
static const char *agi_io_env(const char *key, const char *fallback) {
    const char *s = getenv(key);
    return s ? s : fallback;
}
static int64_t agi_io_env_int(const char *key, int64_t fallback) {
    const char *s = getenv(key);
    if (!s || !*s) return fallback;
    char *end;
    errno = 0;
    long long v = strtoll(s, &end, 10);
    return errno || *end ? fallback : (int64_t)v;
}
static bool agi_io_stdin_eof(void) { return agi_eof; }
static const char *agi_io_read_line(void) {
    size_t n = 0, cap = 256;
    char *line = (char *)malloc(cap);
    if (!line) agi_io_fail("out of memory");
    int c;
    while ((c = getchar()) != EOF && c != '\n') {
        if (n + 1 == cap) {
            if (cap > SIZE_MAX / 2) agi_io_fail("line too long");
            line = (char *)realloc(line, cap *= 2);
            if (!line) agi_io_fail("out of memory");
        }
        line[n++] = (char)c;
    }
    if (ferror(stdin)) agi_io_fail("stdin read failed");
    agi_eof = c == EOF && n == 0;
    if (n && line[n - 1] == '\r') n--;
    line[n] = 0;
    agi_io_validate((const unsigned char *)line, n);
    char *result = agi_str_alloc(n + 1);
    memcpy(result,line,n+1);
    free(line);
    return result;
}

static int64_t agi_io_monotonic_ns(void) {
#ifdef _WIN32
    LARGE_INTEGER ticks, freq;
    if (!QueryPerformanceFrequency(&freq) || !QueryPerformanceCounter(&ticks))
        agi_io_fail("performance counter unavailable");
    return ticks.QuadPart / freq.QuadPart * 1000000000LL +
           (int64_t)((ticks.QuadPart % freq.QuadPart) * 1e9 / freq.QuadPart);
#else
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts)) agi_io_fail("monotonic clock unavailable");
    return (int64_t)ts.tv_sec * 1000000000LL + ts.tv_nsec;
#endif
}

/* Preserve PR15's high-resolution Windows sleep and void/error contract.
 * A separate checked variant is available to callers needing recoverable
 * errors. Bound its wait to avoid the Windows INFINITE sentinel. */
static int64_t agi_io_sleep_ms_checked(int64_t ms) {
    if (ms < 0 || ms > 0xfffffffeLL) return -1;
#ifdef _WIN32
    if (!ms) return 0;
#ifndef CREATE_WAITABLE_TIMER_HIGH_RESOLUTION
#define CREATE_WAITABLE_TIMER_HIGH_RESOLUTION 0x00000002
#endif
    HANDLE timer = CreateWaitableTimerExW(NULL,NULL,CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,TIMER_ALL_ACCESS);
    if (timer) {
        LARGE_INTEGER due;
        due.QuadPart = -ms * 10000;
        BOOL armed = SetWaitableTimer(timer,&due,0,NULL,NULL,FALSE);
        DWORD waited = armed ? WaitForSingleObject(timer,INFINITE) : WAIT_FAILED;
        CloseHandle(timer);
        if (waited == WAIT_OBJECT_0) return 0;
    }
    Sleep((DWORD)ms);
#else
    struct timespec remaining = {(time_t)(ms/1000),(long)((ms%1000)*1000000)};
    while (nanosleep(&remaining,&remaining)) {
        if (errno != EINTR) return -1;
    }
#endif
    return 0;
}
static void agi_io_sleep_ms(int64_t ms) {
    if (ms < 0) agi_io_fail("sleep_ms: negative duration");
    while (ms > 0) {
        int64_t step = ms > 0xfffffffeLL ? 0xfffffffeLL : ms;
        if (agi_io_sleep_ms_checked(step) != 0) agi_io_fail("sleep_ms failed");
        ms -= step;
    }
}

static bool agi_io_file_exists(const char *path) {
    FILE *f = fopen(path, "rb");
    if (!f) return false;
    fclose(f);
    return true;
}
static int64_t agi_io_file_rename(const char *src, const char *dst) {
#ifdef _WIN32
    int64_t status = MoveFileExA(src, dst, MOVEFILE_REPLACE_EXISTING) ? 0 : 1;
#else
    int64_t status = rename(src, dst) == 0 ? 0 : 1;
#endif
    if (!status) agi_cache_changed();
    return status;
}
/* Validate the whole payload before touching the destination. Small batches
 * are packed in one pass; large batches retain bounded stack usage. */
static int64_t agi_io_write_bytes(const char *path, agi_list_f64 xs, bool append) {
    unsigned char buf[16384];
    bool packed_batch = xs.length <= sizeof buf, canonical = true;
    for (size_t i = 0; i < xs.length; i++) {
        unsigned char byte = agi_io_byte(xs.data[i]);
        if (!byte && signbit(xs.data[i])) canonical = false;
        if (packed_batch) buf[i] = byte;
    }
    FILE *f = fopen(path, append ? "ab" : "wb");
    if (!f) return 1;
    uint64_t started = agi_cache_changed();
    for (size_t i = 0; i < xs.length;) {
        size_t n = xs.length - i;
        if (n > sizeof buf) n = sizeof buf;
        if (!packed_batch)
            for (size_t j = 0; j < n; j++) buf[j] = (unsigned char)xs.data[i+j];
        if (fwrite(buf, 1, n, f) != n) { fclose(f); agi_cache_changed(); return 1; }
        i += n;
    }
    int64_t status = fclose(f) == 0 ? 0 : 1;
    uint64_t finished = agi_cache_changed();
    /* Only a successful whole-file write has an exact snapshot. If another
     * native mutation occurred during the write, do not publish a snapshot.
     * As with reads, callers must coordinate concurrent writes to one path. */
    if (!status && !append && canonical && agi_file_cache_limit && finished == started + 1) {
        agi_cache_clear();
        agi_cache_save(path,0,0,false,xs,finished);
    }
    return status;
}
static int64_t agi_io_file_write_bytes(const char *path, agi_list_f64 xs) {
    return agi_io_write_bytes(path,xs,false);
}
static int64_t agi_io_file_append_bytes(const char *path, agi_list_f64 xs) {
    return agi_io_write_bytes(path,xs,true);
}

#ifdef _WIN32
#define AGI_IO_SEEK _fseeki64
#define AGI_IO_TELL _ftelli64
#else
#define AGI_IO_SEEK fseeko
#define AGI_IO_TELL ftello
#endif
static agi_list_f64 agi_io_read(const char *path, int64_t offset, int64_t count, bool floats) {
    bool found;
    int64_t requested = count;
    agi_list_f64 cached = agi_cache_find(path,offset,requested,floats,&found);
    if (found) return cached;
    uint64_t epoch = agi_cache_epoch();
    FILE *f = fopen(path, "rb");
    if (!f || AGI_IO_SEEK(f, 0, SEEK_END)) agi_io_fail("cannot open or seek file");
    int64_t size = AGI_IO_TELL(f);
    if (!floats) count = size;
    int width = floats ? 4 : 1;
    if (offset < 0 || size < offset || count < 0 || count > (size - offset) / width ||
        (uint64_t)count > SIZE_MAX / sizeof(double) || AGI_IO_SEEK(f, offset, SEEK_SET))
        agi_io_fail("invalid file range");
    agi_list_f64 xs = agi_io_list((size_t)count);
    unsigned char buf[4096];
    for (size_t i = 0; i < xs.length;) {
        size_t n = xs.length - i;
        if (n > sizeof buf / width) n = sizeof buf / width;
        if (fread(buf, width, n, f) != n) agi_io_fail("short file read");
        for (size_t j = 0; j < n; j++) {
            if (!floats) { xs.data[i++] = buf[j]; continue; }
            unsigned char *p = buf + 4*j;
            uint32_t bits = p[0] | ((uint32_t)p[1] << 8) |
                ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
            float v;
            memcpy(&v, &bits, 4);
            xs.data[i++] = v;
        }
    }
    fclose(f);
    agi_cache_save(path,offset,requested,floats,xs,epoch);
    return xs;
}
static agi_list_f64 agi_io_file_read_bytes(const char *path) {
    return agi_io_read(path, 0, 0, false);
}
static agi_list_f64 agi_io_file_read_f32le(const char *path, int64_t offset, int64_t count) {
    return agi_io_read(path, offset, count, true);
}
/* Size in bytes, or -1 if the file cannot be opened or measured. */
static int64_t agi_io_file_size(const char *path) {
    FILE *f = fopen(path, "rb");
    if (!f) return -1;
    int64_t size = -1;
    if (!AGI_IO_SEEK(f, 0, SEEK_END)) size = AGI_IO_TELL(f);
    fclose(f);
    return size < 0 ? -1 : size;
}
/* Exactly `count` bytes from `offset`, uncached. A range outside the file
 * terminates with status 2, like the other reads: check file_size first. */
static agi_list_f64 agi_io_file_read_bytes_at(const char *path, int64_t offset, int64_t count) {
    FILE *f = fopen(path, "rb");
    if (!f || AGI_IO_SEEK(f, 0, SEEK_END)) agi_io_fail("cannot open or seek file");
    int64_t size = AGI_IO_TELL(f);
    if (size < 0 || offset < 0 || count < 0 || offset > size || count > size - offset ||
        (uint64_t)count > SIZE_MAX / sizeof(double) || AGI_IO_SEEK(f, offset, SEEK_SET))
        agi_io_fail("invalid file range");
    agi_list_f64 xs = agi_io_list((size_t)count);
    unsigned char buf[4096];
    for (size_t i = 0; i < xs.length;) {
        size_t n = xs.length - i;
        if (n > sizeof buf) n = sizeof buf;
        if (fread(buf, 1, n, f) != n) agi_io_fail("short file read");
        for (size_t j = 0; j < n; j++) xs.data[i++] = buf[j];
    }
    fclose(f);
    return xs;
}
/* A list of exactly n copies of value in one allocation (appending grows by
 * doubling and keeps every old block until the function returns). */
static agi_list_f64 agi_io_list_new(int64_t n, double value) {
    if (n < 0) agi_io_fail("list_new: negative length");
    agi_list_f64 xs = agi_io_list((size_t)n);
    for (size_t i = 0; i < xs.length; ++i) xs.data[i] = value;
    return xs;
}
