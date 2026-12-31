# HTTPS and security

The web client, the web server, the encryption and the certificates are written
in AGILANG and come with the compiler. A program that uses them needs no C
compiler, no OpenSSL and no package, on Linux and on Windows. The C backend
compiles the same code.

## Web pages and services

```agilang
import std.http

fn main() -> i32:
    let page = http_get("https://example.com/")
    print(page.status, page.headers["content-type"], page.body.size())
    let sent = http_post("https://example.com/api", "{\"a\": 1}", "application/json", {"authorization": "Bearer ..."})
    http_download("https://example.com/photo.jpg", "photo.jpg")
    return 0
```

`http_request(method, url, body, headers, timeout_ms, roots)` sets everything.
Up to 5 redirects are followed, never from https to http, and `authorization` and
`cookie` do not travel to another server. `HTTPS_PROXY`, `HTTP_PROXY` and
`NO_PROXY` are respected. A failure throws an `Error` whose `kind` is `http` or
`tls`. The builtins `http.get`, `http.post`, `http.get_json`, `http.post_json` and
`http.request` use the same code in native programs, and give a text with
`{"error": ...}` on failure, as before.

A server:

```agilang
import std.http

fn answer(r: Request) -> Response:
    return http_text("hello " + r.query.get("name", "you"))

fn main() -> i32:
    let identity = TlsIdentity.of(read_text("site.pem"), read_text("site.key"))
    https_serve(net_listen("0.0.0.0", 443), 0, identity, answer)
    return 0
```

`self_signed("localhost")` makes a certificate and a key for tests. A server
answers one visitor after the other and releases all the memory of a request,
unless its handler puts text or objects into something that lives longer: then
some kilobytes for each request stay, so use a database or a file for that.

## `std.security`

| Function | For |
| --- | --- |
| `password_hash(p)`, `password_check(p, stored)`, `password_is_old(stored)` | Passwords of users: PBKDF2 with SHA-256, 600,000 rounds and a random salt |
| `secret_token()`, `secret_number(limit)`, `secret_password()`, `random_bytes(n)` | Secrets, from the random numbers of the operating system |
| `secret_key()`, `encrypt(text, key)`, `decrypt(text, key)`, `encrypt_bytes`, `decrypt_bytes` | Data that others must not read or change: AES-256-GCM |
| `encrypt_with_password`, `decrypt_with_password` | The same with a password |
| `token_sign(claims, secret, seconds)`, `token_check(token, secret)` | Signed tokens (JWT, HS256 only) that end |
| `login_secret()`, `login_address(...)`, `login_code_check(secret, code)` | Codes of authenticator apps (TOTP) |
| `form_token(session, secret)`, `form_token_check(...)` | Web forms that other sites cannot send |
| `html_escape`, `safe_headers`, `safe_cookie` | Pages without foreign scripts |
| `same_text(a, b)` | Comparing secrets without telling by the time |

`std.hash` has SHA-256, SHA-384, SHA-512, HMAC and `sha256_file`. `std.crypto`,
`std.curves`, `std.x509` and `std.tls` hold the parts below, for programs that need
them directly.

## What is inside

- TLS 1.3 for client and server, TLS 1.2 for the client only, with ephemeral keys
  and AES-GCM or ChaCha20-Poly1305. Older versions and ciphers do not exist here.
- Key exchange with X25519, P-256 and P-384; signatures with ECDSA, Ed25519 and
  RSA of 2048 bits or more. SHA-1 certificates are refused.
- The certificate chain, names, dates, uses and path lengths are checked. There is
  no way to switch that off.
- Trusted authorities come from `SSL_CERT_FILE`, then from the files of the system,
  then from the list of Mozilla inside the compiler (MPL 2.0, `std/roots.agi`).

## Limits

- This code is new. It was compared with established libraries and with the
  published test values, and tested with damaged data, but no outside expert has
  examined it. For banking or medical secrets, have that done first, or put a proven
  server such as nginx in front.
- It does not ask whether a certificate was revoked.
- IPv4 only, HTTP/1.1 only, no client certificates, and no TLS 1.2 in the server.
- Secret calculations with RSA and the P-256 and P-384 curves are not hardened against
  attackers who share the same processor.
- A program for the C backend that uses the builtin `http.get` still uses the
  library there; `import std.http` uses this code everywhere.
- On macOS, building needs a C compiler.
