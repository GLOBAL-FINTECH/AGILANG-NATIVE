# C in AGILANG

What C can do, and how to do it in AGILANG. Everything here is written in
AGILANG, works in native programs without a C compiler, and gives the same
results when a program is built with the C backend.

C itself stays available. Programs that use a feature the native backend lacks,
such as AI training, still switch to it automatically.

## The language

| C | AGILANG |
| --- | --- |
| `int32_t *p` | `p: ptr<i32>` |
| `void *p` | `p: ptr` |
| `NULL` | `null` |
| `&x`, `*p`, `p[i]` | `&x`, `p[0]`, `p[i]` |
| `p + 1`, `p - q`, `p < q` | the same |
| `p->next` | `p.next` |
| `(uint8_t *)p` | `let b: ptr<u8> = to_ptr(p)` |
| `(intptr_t)p`, `(void *)n` | `to_addr(p)`, `to_ptr(n)` |
| `sizeof(T)` | `size_of(T)` |
| `int (*f)(int)` | `f: fn(i32) -> i32` |
| `f = square; f(3)` | the same |
| `static int counter = 0;` | `let counter: i32 = 0` outside functions |
| `static const int MAX = 9;` | `const MAX: i32 = 9` outside functions |
| `struct Node` with C's layout | `struct Node`, same sizes and offsets |

```agi
import std.stdio
import std.stdlib

struct Node:
    value: i32
    next: ptr<Node>

fn main() -> void:
    let first: ptr<Node> = malloc(size_of(Node))
    first.value = 7
    first.next = null
    printf("%5d\n", first.value)
    free(first)
```

As in C, nothing checks pointers: a wrong one ends the program or damages its
memory. Two rules are specific to AGILANG:

- Text goes where a `ptr<u8>` is wanted. The other way, `text_at(p)` copies the
  bytes into a new text.
- Text made by a function is released when that function returns. Before
  keeping a pointer to it, copy it with `strdup`.

## The library

Import a module and call its functions by their C names.

| Module | Contents | Missing |
| --- | --- | --- |
| `std.ctype` | all 14 functions | |
| `std.string` | all `mem...` and `str...` functions, with `strdup`, `strndup`, `strnlen` and `strtok_r` | `strerror` |
| `std.stdlib` | `malloc` family, `strtol` family, `strtod`, `atoi` family, `qsort`, `bsearch`, `rand`, `div`, `exit`, `abort` | `atexit`, `system`, `getenv` (use `env`), hexadecimal decimals, wide characters |
| `std.stdio` | files, `fgets`, `fread`, `fseek`, `ungetc`, `printf`, `fprintf`, `scanf`, `sscanf`, `fscanf`, `remove`, `rename` | `%a`, `%n` in `printf`, `tmpfile`, `setvbuf`, `perror` |
| `std.math` | `fmod`, `remainder`, `ldexp`, `frexp`, `modf`, `rint`, `nextafter`, hyperbolic functions, `expm1`, `log1p`, `erf`, `erfc`, `tgamma`, `lgamma` and more | `fma`, `f` and `l` variants |
| `std.time` | `time`, `gmtime`, `timegm`, `strftime`, `asctime`, `difftime` | local time, `clock` |

Differences:

- `sqrt`, `sin`, `exp`, `pow`, `floor` and similar need no import. C's `log(x)`
  is `ln(x)`.
- `printf` and `fprintf` need their format as constant text, and wrong
  arguments are compile errors. `format(...)` returns the text, in place of
  `snprintf`.
- `stdin()`, `stdout()` and `stderr()` are functions.
- Results are exact, including every digit of `printf` and `strtod`. The
  hyperbolic functions, `expm1` and `log1p` can differ in the last digit.
  The new error and gamma functions are numerical approximations, not
  correctly-rounded libm replacements. See [native input and math](NATIVE_INPUT_MATH.md).
- `rand` has its own sequence, as in every C library.
- `strtok`, `gmtime` and `rand` share their memory between tasks, as in C.
- `fclose` is still needed, but written data is never lost without it.

- `scanf` checks its arguments when compiling, like `printf`. It follows the C
  standard where some libraries accept more: `1e` is no number. Hexadecimal
  decimals such as `0x1p3` are not read.

`std.scan` is another way to read text: an input cursor with a length, whose
failed steps change nothing.

## Unions and arrays in structs

```agi
union Number:
    whole: u64
    float: f64
    bytes: u8[8]

struct Packet:
    kind: u8
    data: u8[64]

let n: Number = {float: 1.0}
let p: Packet = {kind: 1}
p.data[0] = 65
```

The layout in memory is that of C. A union starts with one field. An array in a
struct starts with zeros, is copied with the struct, and stands for the address of
its first element, as in C. Its index is not checked.

## Functions of C libraries

```agi
extern "sqlite3" fn sqlite3_open(name: ptr<u8>, db: ptr<ptr<u8>>) -> i32
extern fn getpid() -> i32

fn main() -> void:
    let db: ptr<u8> = null
    if sqlite3_open("data.db", &db) == 0:
        print("open")
```

The name in quotes is the library, `libsqlite3` or `sqlite3.lib`; without one it is
the C library. These functions take numbers, `bool` and pointers. The compiler
cannot check them, so a wrong declaration breaks the program. On Linux and Windows
no C compiler is needed: the program opens the library at the first call.

## Not there yet

Of the C language: bit fields, `goto`, `volatile` for programs, `setjmp`, signals,
passing functions to a C library, and functions that take values of any type.
`...values: T` takes any number of one type.

## Python and JavaScript

Lists of any type, dictionaries, tuples, closures, generic types, enums with
values, interfaces, generators, errors, `async` and more modules are in
[docs/PYTHON_AND_JAVASCRIPT.md](PYTHON_AND_JAVASCRIPT.md). The
[collections library](NATIVE_COLLECTIONS.md) has vectors, maps, queues and sets
whose memory the program manages itself.
