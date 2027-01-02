/* Embedded in programs that call the net_ builtins: blocking IPv4 TCP sockets.
 * Handles are opaque positive i64 values from handle_ids.h; at most 4095
 * sockets are open at once. Failures that depend on the network or the peer
 * return -1 or "" (see net_status); only invalid arguments exit with status 2.
 * Received text is valid UTF-8 without NUL: other bytes become '?', and a
 * character split across reads is completed by the next read. A handle must not
 * be closed while another task is blocked on it. */
#ifdef _WIN32
#include <winsock2.h>
#include <ws2tcpip.h>
typedef SOCKET agi_net_sock;
#define AGI_NET_BAD INVALID_SOCKET
#define agi_net_closesocket closesocket
static SRWLOCK agi_net_lock = SRWLOCK_INIT;
#define AGI_NET_LOCK() AcquireSRWLockExclusive(&agi_net_lock)
#define AGI_NET_UNLOCK() ReleaseSRWLockExclusive(&agi_net_lock)
#else
#include <arpa/inet.h>
#include <netdb.h>
#include <netinet/in.h>
#include <poll.h>
#include <pthread.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <time.h>
#include <unistd.h>
typedef int agi_net_sock;
#define AGI_NET_BAD (-1)
#define agi_net_closesocket close
static pthread_mutex_t agi_net_lock = PTHREAD_MUTEX_INITIALIZER;
#define AGI_NET_LOCK() pthread_mutex_lock(&agi_net_lock)
#define AGI_NET_UNLOCK() pthread_mutex_unlock(&agi_net_lock)
#endif
#if defined(MSG_NOSIGNAL)
#define AGI_NET_SEND_FLAGS MSG_NOSIGNAL
#else
#define AGI_NET_SEND_FLAGS 0
#endif

/* status: 0 open, 1 last read timed out, 2 peer closed, 3 error. */
typedef struct {
    int64_t id;
    agi_net_sock sock;
    int status;
    unsigned char carry[3];
    int carry_n;
} agi_net_slot;
/* A socket's handle is generation * 128 (agi_next_handle(0)); its slot is
 * generation % 4096. Slot 0 is never used. */
#define AGI_NET_SLOTS 4096
static agi_net_slot agi_net_slots[AGI_NET_SLOTS];
static int agi_net_open;

static bool agi_net_started(void) {
#ifdef _WIN32
    static volatile LONG state; /* 0 not started, 1 ready, 2 failed */
    if (state == 0) {
        AGI_NET_LOCK();
        if (state == 0) {
            WSADATA data;
            state = WSAStartup(MAKEWORD(2, 2), &data) == 0 ? 1 : 2;
        }
        AGI_NET_UNLOCK();
    }
    return state == 1;
#else
    return true;
#endif
}

/* The slot index of a live handle, or -1. */
static int agi_net_find(int64_t h) {
    if (h <= 0 || h % 128 != 0) return -1;
    int slot = (int)(h / 128 % AGI_NET_SLOTS);
    if (slot == 0) return -1;
    AGI_NET_LOCK();
    int found = agi_net_slots[slot].id == h ? slot : -1;
    AGI_NET_UNLOCK();
    return found;
}

static agi_net_sock agi_net_socket_of(int64_t h) {
    int s = agi_net_find(h);
    return s < 0 ? AGI_NET_BAD : agi_net_slots[s].sock;
}

static int64_t agi_net_adopt(agi_net_sock sock) {
    AGI_NET_LOCK();
    while (agi_net_open < AGI_NET_SLOTS - 1) {
        int64_t id = agi_next_handle(0);
        if (id <= 0) break;
        int slot = (int)(id / 128 % AGI_NET_SLOTS);
        if (slot == 0 || agi_net_slots[slot].id) continue;
        agi_net_slot fresh = {id, sock, 0, {0}, 0};
        agi_net_slots[slot] = fresh;
        agi_net_open++;
        AGI_NET_UNLOCK();
        return id;
    }
    AGI_NET_UNLOCK();
    agi_net_closesocket(sock);
    return -1;
}

static void agi_net_check_port(int64_t port) {
    if (port < 0 || port > 65535) agi_io_fail("net: port outside 0..65535");
}

static bool agi_net_address(const char *host, int64_t port, struct sockaddr_in *addr) {
    memset(addr, 0, sizeof *addr);
    addr->sin_family = AF_INET;
    addr->sin_port = htons((unsigned short)port);
    /* Dotted IPv4 only (no names): inet_pton is missing from winsock.h. */
    unsigned long ip = 0;
    const char *p = host;
    for (int part = 0; part < 4; part++) {
        if (*p < '0' || *p > '9') return false;
        unsigned v = 0;
        for (int d = 0; *p >= '0' && *p <= '9'; d++, p++) {
            if (d == 3 || (d && v == 0)) return false;
            v = v * 10 + (unsigned)(*p - '0');
        }
        if (v > 255 || *p != (part < 3 ? '.' : 0)) return false;
        if (part < 3) p++;
        ip = ip << 8 | v;
    }
    addr->sin_addr.s_addr = htonl(ip);
    return true;
}

static int64_t agi_io_net_listen(const char *host, int64_t port) {
    agi_net_check_port(port);
    struct sockaddr_in addr;
    if (!agi_net_started() || !agi_net_address(host, port, &addr)) return -1;
    agi_net_sock sock = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (sock == AGI_NET_BAD) return -1;
    int one = 1;
#ifdef _WIN32
    /* Refuse to share the port with another process. */
    setsockopt(sock, SOL_SOCKET, SO_EXCLUSIVEADDRUSE, (const char *)&one, sizeof one);
#else
    /* Allow quick restarts; another live listener still makes bind fail. */
    setsockopt(sock, SOL_SOCKET, SO_REUSEADDR, &one, sizeof one);
#endif
    if (bind(sock, (struct sockaddr *)&addr, sizeof addr) != 0 || listen(sock, 64) != 0) {
        agi_net_closesocket(sock);
        return -1;
    }
    return agi_net_adopt(sock);
}

static int64_t agi_io_net_port(int64_t h) {
    agi_net_sock sock = agi_net_socket_of(h);
    if (sock == AGI_NET_BAD) return -1;
    struct sockaddr_in addr;
#ifdef _WIN32
    int len = sizeof addr;
#else
    socklen_t len = sizeof addr;
#endif
    if (getsockname(sock, (struct sockaddr *)&addr, &len) != 0) return -1;
    return ntohs(addr.sin_port);
}

static int64_t agi_io_net_accept(int64_t h) {
    agi_net_sock sock = agi_net_socket_of(h);
    if (sock == AGI_NET_BAD) return -1;
    agi_net_sock conn = accept(sock, NULL, NULL);
    if (conn == AGI_NET_BAD) return -1;
#ifdef SO_NOSIGPIPE
    int one = 1;
    setsockopt(conn, SOL_SOCKET, SO_NOSIGPIPE, &one, sizeof one);
#endif
    return agi_net_adopt(conn);
}

static int64_t agi_io_net_connect(const char *host, int64_t port) {
    agi_net_check_port(port);
    struct sockaddr_in addr;
    if (!agi_net_started() || !agi_net_address(host, port, &addr) || port == 0) return -1;
    agi_net_sock sock = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (sock == AGI_NET_BAD) return -1;
    if (connect(sock, (struct sockaddr *)&addr, sizeof addr) != 0) {
        agi_net_closesocket(sock);
        return -1;
    }
#ifdef SO_NOSIGPIPE
    int one = 1;
    setsockopt(sock, SOL_SOCKET, SO_NOSIGPIPE, &one, sizeof one);
#endif
    return agi_net_adopt(sock);
}

/* Read and write timeouts in milliseconds; 0 waits forever. */
static int64_t agi_io_net_timeout_ms(int64_t h, int64_t ms) {
    if (ms < 0 || ms > 86400000) agi_io_fail("net_timeout_ms: expected 0..86400000");
    agi_net_sock sock = agi_net_socket_of(h);
    if (sock == AGI_NET_BAD) return -1;
#ifdef _WIN32
    DWORD t = (DWORD)ms;
    const char *p = (const char *)&t;
    int n = sizeof t;
#else
    struct timeval t = {(time_t)(ms / 1000), (suseconds_t)((ms % 1000) * 1000)};
    const void *p = &t;
    socklen_t n = sizeof t;
#endif
    if (setsockopt(sock, SOL_SOCKET, SO_RCVTIMEO, p, n) != 0 ||
        setsockopt(sock, SOL_SOCKET, SO_SNDTIMEO, p, n) != 0)
        return -1;
    return 0;
}

static int64_t agi_io_net_status(int64_t h) {
    int s = agi_net_find(h);
    return s < 0 ? -1 : agi_net_slots[s].status;
}

/* The place in the list of the first socket (0 or less is an empty place)
 * that has something to read, a connection to accept, or has closed or
 * failed; -1 when timeout_ms passed first (-1 waits for ever); -2 for a bad
 * list or handle or a failed wait. */
static int64_t agi_net_poll(agi_list_f64 list, double *marks, int64_t ms);
static int64_t agi_io_net_wait(agi_list_f64 list, int64_t ms) {
    return agi_net_poll(list, NULL, ms);
}

/* The same; every ready place gets 1 in `ready` (others 0), which must be as
 * long as the list. Returns how many are ready, 0 after the timeout, -2. */
static int64_t agi_io_net_wait_many(agi_list_f64 list, agi_list_f64 ready, int64_t ms) {
    if (ready.length != list.length || !ready.data) return -2;
    return agi_net_poll(list, ready.data, ms);
}

static int64_t agi_net_poll(agi_list_f64 list, double *marks, int64_t ms) {
    int64_t n = list.length;
    if (n < 1 || n > 4096 || ms < -1 || ms > 86400000 || !agi_net_started()) return -2;
#ifdef _WIN32
    WSAPOLLFD *fds = (WSAPOLLFD *)calloc((size_t)n, sizeof *fds);
#else
    struct pollfd *fds = (struct pollfd *)calloc((size_t)n, sizeof *fds);
#endif
    int64_t *places = (int64_t *)calloc((size_t)n, sizeof *places);
    if (!fds || !places) { free(fds); free(places); return -2; }
    int64_t count = 0;
    for (int64_t i = 0; i < n; i++) {
        int64_t h = (int64_t)list.data[i];
        if (h <= 0) continue;
        agi_net_sock sock = agi_net_socket_of(h);
        if (sock == AGI_NET_BAD) { free(fds); free(places); return -2; }
        fds[count].fd = sock;
#ifdef _WIN32
        fds[count].events = POLLRDNORM;
#else
        fds[count].events = POLLIN;
#endif
        places[count++] = i;
    }
    int ready;
    if (count == 0) {
#ifdef _WIN32
        if (ms >= 0) Sleep((DWORD)ms);
#else
        if (ms >= 0) { struct timespec t = {(time_t)(ms / 1000), (long)(ms % 1000) * 1000000L}; nanosleep(&t, NULL); }
#endif
        ready = ms >= 0 ? 0 : -1;
    } else {
#ifdef _WIN32
        ready = WSAPoll(fds, (ULONG)count, (INT)ms);
#else
        do ready = poll(fds, (nfds_t)count, (int)ms); while (ready < 0 && errno == EINTR);
#endif
    }
    int64_t found = ready == 0 ? -1 : -2;
    if (marks) {
        for (int64_t i = 0; i < n; i++) marks[i] = 0;
        found = ready >= 0 ? 0 : -2;
    }
    for (int64_t i = 0; ready > 0 && i < count; i++) {
        if (!fds[i].revents) continue;
        if (marks) { marks[places[i]] = 1; found++; }
        else { found = places[i]; break; }
    }
    free(fds);
    free(places);
    return found;
}

static bool agi_net_timed_out(void) {
#ifdef _WIN32
    return WSAGetLastError() == WSAETIMEDOUT;
#else
    return errno == EAGAIN || errno == EWOULDBLOCK;
#endif
}

/* Length of the UTF-8 sequence at p (n bytes available): >0 valid,
 * 0 a valid but incomplete prefix, -1 invalid. NUL counts as invalid. */
static int agi_net_utf8(const unsigned char *p, size_t n) {
    unsigned c = p[0];
    if (c && c < 128) return 1;
    if (c < 0xc2 || c > 0xf4) return -1;
    int count = c < 0xe0 ? 1 : c < 0xf0 ? 2 : 3;
    for (int k = 1; k <= count; k++) {
        if ((size_t)k >= n) return 0;
        unsigned d = p[k];
        if ((d & 0xc0) != 0x80) return -1;
        if (k == 1 && ((c == 0xe0 && d < 0xa0) || (c == 0xed && d >= 0xa0) ||
                       (c == 0xf0 && d < 0x90) || (c == 0xf4 && d >= 0x90)))
            return -1;
    }
    return count + 1;
}

/* Up to max new bytes as text (plus up to 3 carried from the last read).
 * "" when the read timed out, the peer closed or the read failed. */
static const char *agi_io_net_recv(int64_t h, int64_t max) {
    if (max < 1 || max > 16777216) agi_io_fail("net_recv: expected 1..16777216 bytes");
    int s = agi_net_find(h);
    if (s < 0) return "";
    agi_net_slot *slot = &agi_net_slots[s];
    unsigned char *buf = (unsigned char *)malloc((size_t)max + 3);
    if (!buf) agi_io_fail("out of memory");
    for (;;) {
        size_t have = (size_t)slot->carry_n;
        memcpy(buf, slot->carry, have);
        int got = recv(slot->sock, (char *)buf + have, (int)max, 0);
        bool end = got <= 0;
        if (got < 0) slot->status = agi_net_timed_out() ? 1 : 3;
        else if (got == 0) slot->status = 2;
        else { slot->status = 0; have += (size_t)got; }
        if (end && (slot->status == 1 || have == 0)) { free(buf); return ""; }
        char *out = agi_str_alloc(have + 1);
        if (!out) agi_io_fail("out of memory");
        size_t o = 0, i = 0;
        slot->carry_n = 0;
        while (i < have) {
            int len = agi_net_utf8(buf + i, have - i);
            if (len == 0 && !end) {
                slot->carry_n = (int)(have - i);
                memcpy(slot->carry, buf + i, have - i);
                break;
            }
            if (len <= 0) { out[o++] = '?'; i++; continue; }
            memcpy(out + o, buf + i, (size_t)len);
            o += (size_t)len;
            i += (size_t)len;
        }
        out[o] = 0;
        if (o || end) { free(buf); return out; }
        /* Only an incomplete character arrived: wait for the rest. */
    }
}

/* Sends all of text; returns its byte length, or -1 (see net_status). */
static int64_t agi_io_net_send(int64_t h, const char *text) {
    int s = agi_net_find(h);
    if (s < 0) return -1;
    agi_net_slot *slot = &agi_net_slots[s];
    size_t n = strlen(text), done = 0;
    while (done < n) {
        size_t part = n - done > 1048576 ? 1048576 : n - done;
        int sent = send(slot->sock, text + done, (int)part, AGI_NET_SEND_FLAGS);
        if (sent <= 0) {
            slot->status = agi_net_timed_out() ? 1 : 3;
            return -1;
        }
        done += (size_t)sent;
    }
    return (int64_t)n;
}

static int64_t agi_io_net_close(int64_t h) {
    int s = agi_net_find(h);
    if (s < 0) return -1;
    AGI_NET_LOCK();
    agi_net_sock sock = agi_net_slots[s].sock;
    bool mine = agi_net_slots[s].id == h;
    if (mine) { memset(&agi_net_slots[s], 0, sizeof agi_net_slots[s]); agi_net_open--; }
    AGI_NET_UNLOCK();
    if (!mine) return -1;
    /* Finish sending before closing, so the peer sees EOF, not a reset. */
#ifdef _WIN32
    shutdown(sock, 1); /* SD_SEND */
#else
    shutdown(sock, SHUT_WR);
#endif
    agi_net_closesocket(sock);
    return 0;
}

/* The IPv4 addresses of a name, with a blank between them, or "". */
static const char *agi_io_net_lookup(const char *name) {
    struct addrinfo wanted, *found = NULL;
    memset(&wanted, 0, sizeof wanted);
    wanted.ai_family = AF_INET;
    wanted.ai_socktype = SOCK_STREAM;
    if (!agi_net_started() || getaddrinfo(name, NULL, &wanted, &found) != 0) return "";
    char *out = agi_str_alloc(16 * 16 + 1);
    size_t used = 0;
    int count = 0;
    for (struct addrinfo *a = found; a && count < 16; a = a->ai_next, count++) {
        const unsigned char *b =
            (const unsigned char *)&((struct sockaddr_in *)(void *)a->ai_addr)->sin_addr;
        used += (size_t)snprintf(out + used, 17, "%s%u.%u.%u.%u", used ? " " : "", b[0], b[1], b[2],
                                 b[3]);
    }
    out[used] = 0;
    freeaddrinfo(found);
    return out;
}

/* Up to n bytes as they are: their number, 0 at the end, -1 (see net_status). */
static int64_t agi_io_net_read(int64_t h, void *to, int64_t n) {
    int s = agi_net_find(h);
    if (s < 0 || n < 1) return -1;
    agi_net_slot *slot = &agi_net_slots[s];
    int got;
    do got = recv(slot->sock, (char *)to, (int)(n > 1048576 ? 1048576 : n), 0);
#ifdef _WIN32
    while (0);
#else
    while (got < 0 && errno == EINTR);
#endif
    slot->status = got > 0 ? 0 : got == 0 ? 2 : agi_net_timed_out() ? 1 : 3;
    return got;
}

/* Sends all n bytes; returns n, or -1. */
static int64_t agi_io_net_write(int64_t h, void *from, int64_t n) {
    int s = agi_net_find(h);
    if (s < 0) return -1;
    agi_net_slot *slot = &agi_net_slots[s];
    int64_t done = 0;
    while (done < n) {
        int64_t part = n - done > 1048576 ? 1048576 : n - done;
        int sent = send(slot->sock, (const char *)from + done, (int)part, AGI_NET_SEND_FLAGS);
        if (sent <= 0) {
            slot->status = agi_net_timed_out() ? 1 : 3;
            return -1;
        }
        done += sent;
    }
    return n;
}
