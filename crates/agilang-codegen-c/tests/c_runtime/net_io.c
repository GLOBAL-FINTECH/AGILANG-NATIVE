/* net_listen, net_port, net_connect, net_accept, net_send, net_recv,
 * net_timeout_ms and net_close over loopback in one thread: the kernel
 * completes the connection from the listen backlog before accept runs.
 * Also invalid handles, invalid UTF-8 replacement, EOF and the invalid-port
 * and invalid-size exits (driven by scripts/test-native-runtime-c.sh). */
#define _POSIX_C_SOURCE 200809L
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <stdbool.h>
#include <string.h>
#include <math.h>

typedef struct { double *data; size_t length, capacity; bool owns_data; } agi_list_f64;
#include "../../src/failing.h"
#include "../../src/list_scope.h"
#include "../../src/string_scope.h"
#define small char /* Windows RPC SDK macro */
#include "../../src/native_io.h"
#include "../../src/handle_ids.h"
#include "../../src/net_.h"

static const char *recv_all(int64_t conn, size_t want) {
    static char got[70000];
    size_t n = 0;
    got[0] = 0;
    while (n < want) {
        const char *part = agi_io_net_recv(conn, 65536);
        if (!*part) break;
        size_t k = strlen(part);
        assert(n + k < sizeof got);
        memcpy(got + n, part, k + 1);
        n += k;
    }
    return got;
}

int main(int argc, char **argv) {
    if (argc > 1 && !strcmp(argv[1], "bad-port")) agi_io_net_listen("127.0.0.1", 70000);
    if (argc > 1 && !strcmp(argv[1], "bad-size")) agi_io_net_recv(1, 0);
    if (argc > 1 && !strcmp(argv[1], "bad-timeout")) agi_io_net_timeout_ms(1, -1);

    assert(agi_io_net_close(12345) == -1);
    assert(agi_io_net_port(12345) == -1);
    assert(agi_io_net_send(12345, "x") == -1);
    assert(!strcmp(agi_io_net_recv(12345, 10), ""));
    assert(agi_io_net_accept(12345) == -1);
    assert(agi_io_net_listen("not-an-address", 0) == -1);

    int64_t server = agi_io_net_listen("127.0.0.1", 0);
    assert(server > 0);
    int64_t port = agi_io_net_port(server);
    assert(port > 0 && port < 65536);
    /* The port stays exclusive while the listener is open. */
    assert(agi_io_net_listen("127.0.0.1", port) == -1);

    int64_t client = agi_io_net_connect("127.0.0.1", port);
    assert(client > 0 && client != server);
    assert(agi_io_net_timeout_ms(client, 2000) == 0);
    int64_t conn = agi_io_net_accept(server);
    assert(conn > 0 && conn != client);
    assert(agi_io_net_timeout_ms(conn, 2000) == 0);

    const char *request = "GET / HTTP/1.1\r\nHost: x\r\n\r\n";
    assert(agi_io_net_send(client, request) == (int64_t)strlen(request));
    assert(!strcmp(recv_all(conn, strlen(request)), request));

    /* Longer than one recv and one send call. */
    static char big[60001];
    for (int i = 0; i < 60000; i++) big[i] = (char)('a' + i % 26);
    big[60000] = 0;
    assert(agi_io_net_send(conn, big) == 60000);
    assert(!strcmp(recv_all(client, 60000), big));

    /* A small max returns at most that many bytes. */
    assert(agi_io_net_send(client, "abcdef") == 6);
    const char *two = agi_io_net_recv(conn, 2);
    assert(!strcmp(two, "ab"));
    assert(!strcmp(recv_all(conn, 4), "cdef"));

    /* Invalid UTF-8 and NUL bytes from a peer become '?' instead of exiting. */
    unsigned char raw[] = {'o', 'k', 0xff, 0, 0xc3, 0xa9, 0xe2, 0x82, '!'};
    assert(send(agi_net_socket_of(client), (const char *)raw, sizeof raw, 0) == (int)sizeof raw);
    assert(!strcmp(recv_all(conn, 9), "ok\?\?\xc3\xa9\?\?!"));
    assert(agi_io_net_status(conn) == 0);

    /* Encoded UTF-16 surrogates are not Unicode scalars. */
    assert(send(agi_net_socket_of(client), "\xed\xa0\x80.", 4, 0) == 4);
    assert(!strcmp(recv_all(conn, 4), "\?\??."));

    /* A character split across two sends is kept whole. */
    assert(send(agi_net_socket_of(client), "\xc3", 1, 0) == 1);
    assert(!strcmp(agi_io_net_recv(conn, 10), ""));
    assert(agi_io_net_status(conn) == 1);
    assert(send(agi_net_socket_of(client), "\xa9z", 2, 0) == 2);
    assert(!strcmp(recv_all(conn, 3), "\xc3\xa9z"));

    /* A timed-out read returns "" without closing the connection. */
    assert(agi_io_net_timeout_ms(conn, 50) == 0);
    assert(!strcmp(agi_io_net_recv(conn, 10), ""));
    assert(agi_io_net_status(conn) == 1);
    assert(agi_io_net_send(client, "late") == 4);
    assert(agi_io_net_timeout_ms(conn, 2000) == 0);
    assert(!strcmp(recv_all(conn, 4), "late"));

    /* EOF after the peer closes; closed handles are invalid afterwards. */
    assert(agi_io_net_close(client) == 0);
    assert(agi_io_net_close(client) == -1);
    assert(!strcmp(agi_io_net_recv(conn, 10), ""));
    assert(agi_io_net_status(conn) == 2);
    assert(agi_io_net_status(client) == -1);
    /* A new socket reusing the slot does not revive the old handle. */
    int64_t again = agi_io_net_connect("127.0.0.1", port);
    assert(again > 0 && again != client && again % 128 == client % 128);
    assert(agi_io_net_status(client) == -1 && agi_io_net_status(again) == 0);
    assert(agi_io_net_close(again) == 0);
    assert(agi_io_net_close(conn) == 0);
    assert(agi_io_net_close(server) == 0);
    assert(agi_io_net_port(server) == -1);

    /* Refused connection. */
    assert(agi_io_net_connect("127.0.0.1", port) == -1);

    puts("PASS: net_io loopback, partial reads, sanitising, timeouts, EOF and invalid handles");
    return 0;
}
