# Native backend

AGILANG can turn a program into an executable by itself. No C compiler,
assembler, linker or runtime library is needed on the computer that builds it
or on the one that runs it.

```sh
agilang build app.agi --backend native
agilang run --backend native app.agi
agilang build app.agi --target x86_64-windows   # from any supported system
```

## Choosing a backend

| `--backend` | Meaning |
|---|---|
| `auto` (default) | Native; the C backend for programs that native cannot build |
| `native` | Machine code directly from AGILANG |
| `c` | Generated C, compiled and linked by the system's C compiler |

When `auto` uses the C backend it says which feature made it do so. That needs a
C compiler and the runtime library; without them the build stops and lists the
unsupported lines. On macOS `auto` always uses C.

`AGILANG_BACKEND` sets the default. `--target` always uses the native backend.

Targets: `x86_64-linux`, `aarch64-linux` and `x86_64-windows`, plus
`x86_64-kernel` and `x86_64-agi` for operating system kernels and the programs
they run; see `kernel/native/README.md`. Programs need
Linux 3.17 or Windows 10, and on x86-64 a CPU with SSE4.1 (2008 or later).
macOS is not supported yet, so it keeps using the C backend.

## What it supports

The whole core language: functions, numbers, text, `if`, `while`, `for`,
`match`, structs, enums, numeric and nested lists. Of the builtins: `print`,
`to_string`, mathematics, statistics, lists, text and bytes, files, arguments,
environment variables, standard input, clock and sleep, tasks, channels and
counters, TCP networking, and objects as JSON text.

Not yet: HTTP requests, AGIDB, audio, tensors, automatic gradients, GPU, the
file cache and `throw`. The compiler names each unsupported use and its line. Those
programs use the C backend.

## Differences from the C backend

- Results of `sin`, `exp` and similar functions can differ in the last of 17
  digits. In tests both were within one unit in the last place.
- Dividing a whole number by zero prints an error and exits with status 2.
- Whole numbers wrap on overflow. In C the result is undefined.
- Programs are tens of kilobytes. Loops run at similar speed; programs with
  many small calls or heavy use of functions such as `exp` can be 2-4 times
  slower.

## How it works

`agilang-codegen-native` has four parts:

- `lower.rs` translates typed HIR to Cranelift's intermediate form. Cranelift is
  a code generation library compiled into `agilang`, not a separate tool.
- `runtime.agi` is the runtime, written in AGILANG: memory, text, exact decimal
  output, lists, mathematics, files and program start. It talks to the Linux
  kernel or to `kernel32.dll` directly. Only the functions a program reaches
  are included.
- `link.rs` places the functions and writes the ELF or PE file.
- `kernel.rs` adds the entry and interrupt code of kernels, and lays out kernels
  and their programs.
