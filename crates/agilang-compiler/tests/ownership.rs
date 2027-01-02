//! Ownership and borrowing of handles (AGMEM-016I-01 to 09): moves, use after move, use
//! after release, release twice, moves in branches, loops, `try` and inner
//! functions, handles kept out of floating-point storage, shared and
//! mutable borrows, conflicting borrows, borrows that would outlive their
//! owner, handles in containers, leaks, overwrites, release outcomes,
//! and shadowing. Each refused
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
        "release in one branch (the other holds no tensor), use after",
        "fn main() -> i64:\n    let a = gpu_tensor_new(4)\n    if a > 0:\n        gpu_tensor_release(a)\n    gpu_tensor_fill(a, 0, 4, 1.0)\n    return 0\n",
        "E2402",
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
    (
        "a borrow used after its owner was released",
        "fn main() -> i64:\n    let a = gpu_tensor_new(4)\n    let r: &handle<GpuTensor> = a\n    gpu_tensor_release(a)\n    return gpu_tensor_fill(r, 0, 4, 0.0)\n",
        "E2407",
    ),
    (
        "a borrow used in a later loop pass after its owner was released",
        "fn main() -> i64:\n    let a = gpu_tensor_new(4)\n    let r: &mut handle<GpuTensor> = a\n    let i = 0\n    while i < 2:\n        gpu_tensor_fill(r, 0, 4, 0.0)\n        if i == 0:\n            gpu_tensor_release(a)\n            a = gpu_tensor_new(4)\n        i += 1\n    return gpu_tensor_release(a)\n",
        "E2407",
    ),
    (
        "a borrow used after a try that may have released its owner",
        "fn main() -> i64:\n    let a = gpu_tensor_new(4)\n    let r: &handle<GpuTensor> = a\n    try:\n        gpu_tensor_release(a)\n    catch e:\n        print(\"x\")\n    return gpu_tensor_fill(r, 0, 4, 0.0)\n",
        "E2407",
    ),
    (
        "changing a tensor through a shared borrow",
        "fn fill(t: &handle<GpuTensor>) -> i64:\n    return gpu_tensor_fill(t, 0, 4, 0.0)\n\nfn main() -> i64:\n    return 0\n",
        "E2408",
    ),
    (
        "an inner function called after the handle it captured was released",
        "fn main() -> i64:\n    let a = gpu_tensor_new(4)\n    let f = fn() -> bool => a > 0\n    gpu_tensor_release(a)\n    f()\n    return 0\n",
        "E2407",
    ),
    (
        "taking ownership out of a list",
        "fn main() -> i64:\n    let ts: list<handle<GpuTensor>> = [gpu_tensor_new(2)]\n    let h: handle<GpuTensor> = ts[0]\n    return gpu_tensor_release(h)\n",
        "E2410",
    ),
    (
        "releasing a handle borrowed from a list",
        "fn main() -> i64:\n    let ts: list<handle<GpuTensor>> = [gpu_tensor_new(2)]\n    let h = ts[0]\n    return gpu_tensor_release(h)\n",
        "E2405",
    ),
    (
        "a borrow used after its list was replaced",
        "fn main() -> i64:\n    let ts: list<handle<GpuTensor>> = [gpu_tensor_new(2)]\n    let h = ts[0]\n    ts = []\n    return gpu_tensor_fill(h, 0, 2, 0.0)\n",
        "E2407",
    ),
    (
        "releasing a handle an escaping inner function captured",
        "fn later(f: fn() -> bool) -> i64:\n    return 0\n\nfn main() -> i64:\n    let a = gpu_tensor_new(4)\n    later(fn() -> bool => a > 0)\n    return gpu_tensor_release(a)\n",
        "E2411",
    ),
    (
        "taking ownership out of a struct field",
        "struct P:\n    t: handle<GpuTensor>\n\nfn main() -> i64:\n    let p: P = {t: gpu_tensor_new(2)}\n    let h: handle<GpuTensor> = p.t\n    return gpu_tensor_release(h)\n",
        "E2410",
    ),
    (
        "returning a list holding borrows of a local owner",
        "fn make() -> list<handle<GpuTensor>>:\n    let x = gpu_tensor_new(2)\n    let r: &handle<GpuTensor> = x\n    let h: list<handle<GpuTensor>> = [0]\n    h[0] = r\n    return h\n\nfn main() -> i64:\n    return 0\n",
        "E2409",
    ),
    (
        "moving through a mutable borrow",
        "fn take(t: handle<GpuTensor>) -> i64:\n    return gpu_tensor_release(t)\n\nfn lend(t: &mut handle<GpuTensor>) -> i64:\n    return take(t)\n\nfn main() -> i64:\n    return 0\n",
        "E2405",
    ),
    (
        "a mutable borrow used after a shared borrow of the same owner",
        "fn main() -> i64:\n    let a = gpu_tensor_new(4)\n    let m: &mut handle<GpuTensor> = a\n    let r: &handle<GpuTensor> = a\n    gpu_tensor_fill(m, 0, 4, 0.0)\n    return gpu_tensor_release(a)\n",
        "E2407",
    ),
    (
        "one owner lent to change and to read in one call",
        "fn copy_into(dst: &mut handle<GpuTensor>, src: &handle<GpuTensor>) -> i64:\n    return 0\n\nfn main() -> i64:\n    let a = gpu_tensor_new(4)\n    copy_into(a, a)\n    return gpu_tensor_release(a)\n",
        "E2406",
    ),
    (
        "releasing through a shared borrow",
        "fn done(t: &handle<GpuTensor>) -> i64:\n    return gpu_tensor_release(t)\n\nfn main() -> i64:\n    return 0\n",
        "E2405",
    ),
    (
        "returning a borrow of a local owner",
        "fn make() -> &handle<GpuTensor>:\n    let a = gpu_tensor_new(4)\n    return a\n\nfn main() -> i64:\n    return 0\n",
        "E2409",
    ),
    (
        "returning a local borrow",
        "fn make() -> &handle<GpuTensor>:\n    let a = gpu_tensor_new(4)\n    let r: &handle<GpuTensor> = a\n    return r\n\nfn main() -> i64:\n    return 0\n",
        "E2409",
    ),
    (
        "two mutable borrows of one owner in one call",
        "fn both(x: &mut handle<GpuTensor>, y: &mut handle<GpuTensor>) -> i64:\n    return 0\n\nfn main() -> i64:\n    let a = gpu_tensor_new(4)\n    both(a, a)\n    return gpu_tensor_release(a)\n",
        "E2406",
    ),
    (
        "use after a release whose status says it succeeded",
        "fn main() -> i64:\n    let a = gpu_tensor_new(4)\n    let status = gpu_tensor_release(a)\n    if status == 0:\n        return gpu_tensor_fill(a, 0, 4, 0.0)\n    return gpu_tensor_release(a)\n",
        "E2402",
    ),
    (
        "a handle still owned when a loop body ends",
        "fn main() -> i64:\n    let i = 0\n    while i < 2:\n        let t = gpu_tensor_new(4)\n        i += 1\n    return 0\n",
        "E2414",
    ),
    (
        "a handle still owned when break leaves the loop",
        "fn main() -> i64:\n    while true:\n        let t = gpu_tensor_new(4)\n        if t > 0:\n            break\n        gpu_tensor_release(t)\n    return 0\n",
        "E2414",
    ),
    (
        "a handle still owned when the function returns",
        "fn main() -> i64:\n    let a = gpu_tensor_new(4)\n    print(a > 0)\n    return 0\n",
        "E2414",
    ),
    (
        "an owned parameter neither released, moved nor returned",
        "fn keep(t: handle<GpuTensor>) -> i64:\n    return 0\n\nfn main() -> i64:\n    return 0\n",
        "E2414",
    ),
    (
        "a handle released on only some paths",
        "fn main() -> i64:\n    let a = gpu_tensor_new(4)\n    let n = 3\n    if n > 2:\n        gpu_tensor_release(a)\n    return 0\n",
        "E2414",
    ),
    (
        "a handle still owned when an error is thrown outside try",
        "fn main() -> i64:\n    let a = gpu_tensor_new(4)\n    if a > 0:\n        throw Error(\"x\", \"y\")\n    return 0\n",
        "E2414",
    ),
    (
        "a new value for an owner that still holds a resource",
        "fn main() -> i64:\n    let a = gpu_tensor_new(4)\n    a = gpu_tensor_new(8)\n    return gpu_tensor_release(a)\n",
        "E2415",
    ),
    (
        "a shadowing variable does not hide the outer release",
        "fn main() -> i64:\n    let a = gpu_tensor_new(4)\n    if a > 0:\n        gpu_tensor_release(a)\n        let a = gpu_tensor_new(2)\n        gpu_tensor_release(a)\n    return gpu_tensor_fill(a, 0, 4, 0.0)\n",
        "E2402",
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
    (
        "shared and mutable borrows, borrowed parameters, a borrow returned from a parameter and from a list parameter",
        "fn size(t: &handle<GpuTensor>) -> bool:\n    return t > 0\n\nfn clear(t: &mut handle<GpuTensor>) -> i64:\n    return gpu_tensor_fill(t, 0, 4, 0.0)\n\nfn first(ts: list<handle<GpuTensor>>) -> &mut handle<GpuTensor>:\n    return ts[0]\n\nfn pass(t: &handle<GpuTensor>) -> &handle<GpuTensor>:\n    return t\n\nfn main() -> i64:\n    let a = gpu_tensor_new(4)\n    size(a)\n    size(a)\n    clear(a)\n    let r: &handle<GpuTensor> = a\n    let s: &handle<GpuTensor> = a\n    print(r > 0 and s > 0)\n    let m: &mut handle<GpuTensor> = a\n    gpu_tensor_fill(m, 0, 4, 1.0)\n    let ts: list<handle<GpuTensor>> = [gpu_tensor_new(2)]\n    let e = first(ts)\n    gpu_tensor_fill(e, 0, 2, 1.0)\n    let p = pass(a)\n    print(p > 0)\n    gpu_tensor_release(ts[0])\n    print(\"ok\")\n    return gpu_tensor_release(a) & 0\n",
    ),
    (
        "borrowed parameters kept in a local list and returned",
        "fn pair(a: &handle<GpuTensor>, b: &handle<GpuTensor>) -> list<handle<GpuTensor>>:\n    let h: list<handle<GpuTensor>> = [0, 0]\n    h[0] = a\n    h[1] = b\n    return h\n\nfn main() -> i64:\n    let x = gpu_tensor_new(2)\n    let y = gpu_tensor_new(2)\n    let both = pair(x, y)\n    print(len(both))\n    gpu_tensor_release(x)\n    return gpu_tensor_release(y) & 0\n",
    ),
    (
        "a failed release keeps ownership: stored and released again",
        "fn main() -> i64:\n    let a = gpu_tensor_new(4)\n    if a <= 0:\n        return 1\n    let keep: list<handle<GpuTensor>> = []\n    let status = gpu_tensor_release(a)\n    if status != 0 and status != 2:\n        append(keep, a)\n    if gpu_tensor_release(keep[0]) != 0:\n        print(\"still failing\")\n    print(\"ok\")\n    return 0\n",
    ),
    (
        "a failed gpu_tensor_new holds nothing; retried in a loop",
        "fn main() -> i64:\n    let a = gpu_tensor_new(4)\n    if a <= 0:\n        print(\"no gpu\")\n        return 0\n    let b = gpu_tensor_new(4)\n    while b <= 0:\n        b = gpu_tensor_new(4)\n    gpu_tensor_release(b)\n    return gpu_tensor_release(a) & 0\n",
    ),
    (
        "a method grows a list of its own object",
        "class Bag:\n    items: array = []\n\n    fn add(x: f64) -> i64:\n        append(self.items, x)\n        return len(self.items)\n\nfn main() -> i64:\n    let b = Bag()\n    b.add(1.0)\n    b.add(2.0)\n    print(len(b.items))\n    return 0\n",
    ),
    (
        "release in finally after an error",
        "fn risky(t: &handle<GpuTensor>) -> i64:\n    if t > 0:\n        throw Error(\"x\", \"y\")\n    return 0\n\nfn main() -> i64:\n    let a = gpu_tensor_new(4)\n    try:\n        risky(a)\n    catch e:\n        print(\"caught\")\n    finally:\n        gpu_tensor_release(a)\n    print(\"ok\")\n    return 0\n",
    ),
    (
        "handles rotated through a loop settle without an iteration limit",
        "fn main() -> i64:\n    let a = gpu_tensor_new(1)\n    let b = gpu_tensor_new(1)\n    let c = gpu_tensor_new(1)\n    let d = gpu_tensor_new(1)\n    let i = 0\n    while i < 10:\n        let t = a\n        a = b\n        b = c\n        c = d\n        d = t\n        i += 1\n    gpu_tensor_release(a)\n    gpu_tensor_release(b)\n    gpu_tensor_release(c)\n    gpu_tensor_release(d)\n    print(\"ok\")\n    return 0\n",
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
