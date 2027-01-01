/* Memory, streams and the clock, as standard C offers them. A stream is a
 * FILE pointer held in a number; 0 and -1 are never valid streams. */
static void *agi_io_mem_alloc(int64_t n) {
    return n < 0 || (uint64_t)n > SIZE_MAX ? NULL : malloc(n ? (size_t)n : 1);
}
static void *agi_io_mem_resize(void *p, int64_t n) {
    return n < 0 || (uint64_t)n > SIZE_MAX ? NULL : realloc(p, n ? (size_t)n : 1);
}
static void agi_io_mem_free(void *p) { free(p); }
static void agi_io_mem_copy(void *to, void *from, int64_t n) {
    if (n > 0) memmove(to, from, (size_t)n);
}
static void agi_io_mem_fill(void *to, int64_t byte, int64_t n) {
    if (n > 0) memset(to, (int)(byte & 255), (size_t)n);
}
static const char *agi_io_text_at(void *p) {
    if (!p) agi_io_fail("text_at: null pointer");
    size_t n = strlen((const char *)p) + 1;
    char *out = agi_str_alloc(n);
    memcpy(out, p, n);
    return out;
}
/* 8 bytes at p + at as a little-endian number; any alignment. */
static int64_t agi_io_load_le64(void *p, int64_t at) {
    int64_t v;
    memcpy(&v, (char *)p + at, 8);
    return v;
}
/* count bytes from p as a text, in one copy. */
static const char *agi_io_text_span(void *p, int64_t n) {
    if (n <= 0) return "";
    if (!p) agi_io_fail("text_span: null pointer");
    char *out = agi_str_alloc((size_t)n + 1);
    memcpy(out, p, (size_t)n);
    out[n] = 0;
    return out;
}
/* The native allocator's counts (AGMEM); C's malloc does not give them. */
static int64_t agi_io_mem_stats(int64_t field) { (void)field; return -1; }
/* The C library's allocator keeps its own pages. */
static int64_t agi_io_mem_trim(void) { return 0; }
/* A copy of text in the newest scope. */
static const char *agi_io_text_copy(const char *s) {
    size_t n = strlen(s);
    if (!n) return "";
    char *out = agi_str_alloc(n + 1);
    memcpy(out, s, n + 1);
    return out;
}
/* Regions: everything scoped after region_begin can be released at once,
 * after region_switch has moved new memory (copies of what is kept) to
 * start again from the region's mark. */
static int64_t agi_io_region_begin(void) { return (int64_t)(uintptr_t)agi_str_top; }
static int64_t agi_io_region_switch(int64_t mark) {
    agi_str_block *inner = agi_str_top;
    agi_str_top = (agi_str_block *)(uintptr_t)mark;
    return (int64_t)(uintptr_t)inner;
}
static void agi_io_region_free(int64_t inner, int64_t mark) {
    agi_str_block *end = (agi_str_block *)(uintptr_t)mark;
    agi_str_block *b = (agi_str_block *)(uintptr_t)inner;
    while (b != end) {
        if (!b) agi_io_fail("region_free: the region's mark is not in its memory");
        b = AGI_STR_PREV(b);
    }
    b = (agi_str_block *)(uintptr_t)inner;
    while (b != end) {
        agi_str_block *older = AGI_STR_PREV(b);
        if ((uintptr_t)b->prev & 1) {
            void *part = *(void **)(void *)b->text;
            if (part) agi_part_drop(part);
        }
        free(b);
        b = older;
    }
}
static int64_t agi_io_float_bits(double x) { int64_t n; memcpy(&n, &x, 8); return n; }
static double agi_io_bits_float(int64_t n) { double x; memcpy(&x, &n, 8); return x; }
static int64_t agi_io_unix_time_ns(void) {
    struct timespec now;
    if (timespec_get(&now, TIME_UTC) != TIME_UTC) agi_io_fail("clock unavailable");
    return (int64_t)now.tv_sec * 1000000000LL + now.tv_nsec;
}
static void agi_io_process_exit(int64_t code) { exit((int)code); }
static int64_t agi_io_file_remove(const char *name) {
    int64_t status = remove(name) == 0 ? 0 : 1;
    agi_cache_changed();
    return status;
}
static int64_t agi_io_stream_standard(int64_t which) {
    FILE *f = which == 0 ? stdin : which == 1 ? stdout : which == 2 ? stderr : NULL;
    return f ? (int64_t)(intptr_t)f : -1;
}
/* 0 read, 1 replace, 2 append; 3 to 5 the same, reading and writing. */
static int64_t agi_io_stream_open(const char *name, int64_t mode) {
    static const char *const modes[] = {"rb", "wb", "ab", "r+b", "w+b", "a+b"};
    if (mode < 0 || mode > 5) return -1;
    FILE *f = fopen(name, modes[mode]);
    if (mode) agi_cache_changed();
    return f ? (int64_t)(intptr_t)f : -1;
}
static int64_t agi_io_stream_read(int64_t stream, void *to, int64_t n) {
    FILE *f = (FILE *)(intptr_t)stream;
    if (n <= 0) return n < 0 ? -1 : 0;
    if (f == stdin) { /* up to the end of a line */
        int64_t done = 0;
        for (int c; done < n && (c = getchar()) != EOF;) {
            ((unsigned char *)to)[done++] = (unsigned char)c;
            if (c == '\n') break;
        }
        return done;
    }
    fseek(f, 0, SEEK_CUR); /* allowed after a write */
    size_t got = fread(to, 1, (size_t)n, f);
    return got == 0 && ferror(f) ? -1 : (int64_t)got;
}
static int64_t agi_io_stream_write(int64_t stream, void *from, int64_t n) {
    FILE *f = (FILE *)(intptr_t)stream;
    if (n <= 0) return n < 0 ? -1 : 0;
    if (f != stdout && f != stderr) fseek(f, 0, SEEK_CUR);
    size_t put = fwrite(from, 1, (size_t)n, f);
    agi_cache_changed();
    return put < (size_t)n || fflush(f) ? -1 : (int64_t)put;
}
static int64_t agi_io_stream_seek(int64_t stream, int64_t offset, int64_t from) {
    FILE *f = (FILE *)(intptr_t)stream;
    int whence = from == 0 ? SEEK_SET : from == 1 ? SEEK_CUR : SEEK_END;
#ifdef _WIN32
    return _fseeki64(f, offset, whence) ? -1 : _ftelli64(f);
#else
    return fseek(f, (long)offset, whence) ? -1 : (int64_t)ftell(f);
#endif
}
/* Waits until what was written is on the disk. */
#if defined(_WIN32)
#include <io.h>
static int64_t agi_io_stream_sync(int64_t stream) {
    FILE *f = (FILE *)(intptr_t)stream;
    return fflush(f) || _commit(_fileno(f)) ? -1 : 0;
}
#else
#include <unistd.h>
static int64_t agi_io_stream_sync(int64_t stream) {
    FILE *f = (FILE *)(intptr_t)stream;
    return fflush(f) || fsync(fileno(f)) ? -1 : 0;
}
#endif
static int64_t agi_io_stream_close(int64_t stream) {
    return fclose((FILE *)(intptr_t)stream) ? -1 : 0;
}
/* Bytes that nobody can guess, from the operating system. There is no useful
 * way to go on without them. */
#if defined(_WIN32)
extern unsigned char __stdcall SystemFunction036(void *, unsigned long);
#elif defined(__APPLE__)
extern void arc4random_buf(void *, size_t);
#else
extern long syscall(long, ...);
#include <sys/syscall.h>
#endif
static void agi_io_random_fill(void *to, int64_t n) {
    unsigned char *p = (unsigned char *)to;
    while (n > 0) {
        size_t part = n > 256 ? 256 : (size_t)n;
#if defined(_WIN32)
        if (!SystemFunction036(p, (unsigned long)part)) agi_io_fail("no random numbers");
#elif defined(__APPLE__)
        arc4random_buf(p, part);
#else
        long got = syscall(SYS_getrandom, p, part, 0);
        if (got < 0 && errno == EINTR) continue;
        if (got != (long)part) agi_io_fail("no random numbers");
#endif
        p += part;
        n -= (int64_t)part;
    }
}
