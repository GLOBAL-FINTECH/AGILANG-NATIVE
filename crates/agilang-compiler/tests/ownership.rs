//! Ownership of handles (AGMEM-016I-01/02/03): moves, use after move, use
//! after release, release twice, moves in branches, loops, `try` and inner
//! functions, and handles kept out of floating-point storage. Each refused
//! program must fail with its error code; each accepted one must pass. The
//! accepted ones also run on both backends as examples/native/ownership_probe.agi.

use agilang_compiler::{hir, SourceFile};

fn errors(text: &str) -> Vec<String> {
    let source = SourceFile::new("ownership.agi", text);
    match hir(&source) {
        Ok(_) => Vec::new(),
        Err(errors) => errors.iter().map(|e| e.render(&source)).collect(),
    }
}

const REFUSED: &[(&str, &str, &str)] = &[
    (
        "use after moving into a function",
        "fn consume(t: handle<GpuTensor>) -> i64:\n    return gpu_tensor_release(t)\n\nfn main() -> i64:\n    let a = gpu_tensor_new(4)\n    consume(a)\n    return gpu_tensor_release(a)\n",
        "E2401",
    ),
    (
        "access after move",
        "fn main() -> i64:\n    let a = gpu_tensor_new(4)\n    let b = a\n    gpu_tensor_fill(a, 0, 4, 1.0)\n    return 0\n",
        "E2401",
    ),
    (
        "use after release",
        "fn main() -> i64:\n    let a = gpu_tensor_new(4)\n    gpu_tensor_release(a)\n    let back = gpu_tensor_read(a, 0, 4)\n    return 0\n",
        "E2402",
    ),
    (
        "release in one branch, use after",
        "fn main() -> i64:\n    let a = gpu_tensor_new(4)\n    if a > 0:\n        gpu_tensor_release(a)\n    gpu_tensor_fill(a, 0, 4, 1.0)\n    return 0\n",
        "E2403",
    ),
    (
        "release a captured handle in an inner function",
        "fn main() -> i64:\n    let a = gpu_tensor_new(4)\n    let f = fn() -> i64 => gpu_tensor_release(a)\n    return f()\n",
        "E2404",
    ),
    (
        "copy exclusive ownership",
        "fn main() -> i64:\n    let a = gpu_tensor_new(4)\n    let b = a\n    let c = a\n    return 0\n",
        "E2401",
    ),
    (
        "handle converted to f64",
        "fn main() -> i64:\n    let a = gpu_tensor_new(4)\n    let x: f64 = to_f64(a)\n    return 0\n",
        "E2036",
    ),
    (
        "handle stored in an f64 variable",
        "fn main() -> i64:\n    let a = gpu_tensor_new(4)\n    let x: f64 = a\n    return 0\n",
        "E2001",
    ),
    (
        "use after storing in a list",
        "fn main() -> i64:\n    let a = gpu_tensor_new(4)\n    let all = [a]\n    return gpu_tensor_release(a)\n",
        "E2401",
    ),
    (
        "release inside a loop",
        "fn main() -> i64:\n    let a = gpu_tensor_new(4)\n    let i = 0\n    while i < 2:\n        gpu_tensor_release(a)\n        i += 1\n    return 0\n",
        "E2403",
    ),
    (
        "move inside try, release in catch",
        "fn risky(t: handle<GpuTensor>) -> i64:\n    throw Error(\"x\", \"y\")\n\nfn main() -> i64:\n    let a = gpu_tensor_new(4)\n    try:\n        risky(a)\n    catch e:\n        gpu_tensor_release(a)\n    return 0\n",
        "E2403",
    ),
    (
        "release twice",
        "fn main() -> i64:\n    let a = gpu_tensor_new(4)\n    gpu_tensor_release(a)\n    gpu_tensor_release(a)\n    return 0\n",
        "E2402",
    ),
    (
        "handle stored in an f64 list element",
        "fn main() -> i64:\n    let a = gpu_tensor_new(4)\n    let xs: array = [0.0]\n    xs[0] = a\n    return 0\n",
        "E2036",
    ),
    (
        "yield then release",
        "fn tensors() -> Generator<handle<GpuTensor>>:\n    let t: handle<GpuTensor> = gpu_tensor_new(4)\n    yield t\n    gpu_tensor_release(t)\n\nfn main() -> i64:\n    return 0\n",
        "E2401",
    ),
    (
        "moved in a match arm, used after",
        "enum K:\n    A\n    B\n\nfn main() -> i64:\n    let a = gpu_tensor_new(4)\n    let k = K.A\n    match k:\n        K.A:\n            gpu_tensor_release(a)\n        K.B:\n            print(1)\n    return gpu_tensor_release(a)\n",
        "E2403",
    ),
    (
        "returned after release",
        "fn make() -> handle<GpuTensor>:\n    let a = gpu_tensor_new(4)\n    gpu_tensor_release(a)\n    return a\n\nfn main() -> i64:\n    return 0\n",
        "E2402",
    ),
    (
        "appended to a list, then released",
        "fn main() -> i64:\n    let a = gpu_tensor_new(4)\n    let xs: list<handle<GpuTensor>> = []\n    append(xs, a)\n    return gpu_tensor_release(a)\n",
        "E2401",
    ),
];

const ACCEPTED: &[(&str, &str)] = &[
    (
        "moves through variables and functions, release in both branches, a new value after release, a fresh handle per loop iteration",
        "fn consume(t: handle<GpuTensor>) -> i64:\n    return gpu_tensor_release(t)\n\nfn make() -> handle<GpuTensor>:\n    let t = gpu_tensor_new(4)\n    return t\n\nfn main() -> i64:\n    let a = make()\n    let b = a\n    if b > 0:\n        gpu_tensor_fill(b, 0, 4, 1.0)\n    consume(b)\n    let c = gpu_tensor_new(4)\n    if c > 0:\n        gpu_tensor_release(c)\n    else:\n        gpu_tensor_release(c)\n    c = gpu_tensor_new(2)\n    gpu_tensor_release(c)\n    let i = 0\n    while i < 3:\n        let d = gpu_tensor_new(2)\n        gpu_tensor_release(d)\n        i += 1\n    print(\"ok\")\n    return 0\n",
    ),
    (
        "release in finally after a try",
        "fn main() -> i64:\n    let a = gpu_tensor_new(4)\n    try:\n        gpu_tensor_fill(a, 0, 4, 1.0)\n    catch e:\n        print(\"failed\")\n    finally:\n        gpu_tensor_release(a)\n    print(\"ok\")\n    return 0\n",
    ),
    (
        "early return before release",
        "fn main() -> i64:\n    let a = gpu_tensor_new(4)\n    if a < 0:\n        return 1\n    gpu_tensor_release(a)\n    print(\"ok\")\n    return 0\n",
    ),
    (
        "break out of a loop before release",
        "fn main() -> i64:\n    let a = gpu_tensor_new(4)\n    while true:\n        if a < 0:\n            break\n        break\n    gpu_tensor_release(a)\n    return 0\n",
    ),
    (
        "moved on every path, then given a new value",
        "fn take(t: handle<GpuTensor>) -> i64:\n    return gpu_tensor_release(t)\n\nfn main() -> i64:\n    let a = gpu_tensor_new(4)\n    if a > 0:\n        take(a)\n    else:\n        gpu_tensor_release(a)\n    a = gpu_tensor_new(2)\n    return gpu_tensor_release(a)\n",
    ),
    (
        "an inner function that only reads a captured handle",
        "fn main() -> i64:\n    let a = gpu_tensor_new(4)\n    let f = fn() -> bool => a > 0\n    f()\n    return gpu_tensor_release(a)\n",
    ),
    (
        "stored in a typed list and struct field",
        "struct Pair:\n    t: handle<GpuTensor>\n\nfn main() -> i64:\n    let a = gpu_tensor_new(4)\n    let xs: list<handle<GpuTensor>> = [a]\n    let b = gpu_tensor_new(4)\n    let p: Pair = {t: b}\n    gpu_tensor_release(xs[0])\n    return gpu_tensor_release(p.t)\n",
    ),
    (
        "handle kept as a plain i64 number",
        "fn main() -> i64:\n    let a = gpu_tensor_new(4)\n    let n: i64 = a\n    gpu_tensor_release(a)\n    return n & 0\n",
    ),
];

#[test]
fn refused_programs() {
    for (what, text, code) in REFUSED {
        let found = errors(text);
        assert!(
            found.iter().any(|e| e.contains(&format!("[{code}]"))),
            "{what}: expected {code}, got {found:?}"
        );
    }
}

#[test]
fn accepted_programs() {
    for (what, text) in ACCEPTED {
        let found = errors(text);
        assert!(found.is_empty(), "{what}: {found:?}");
    }
}
