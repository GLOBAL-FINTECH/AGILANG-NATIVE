//! Address kinds and handles (AGMEM-016H): a physical address is not a CPU
//! address, a GPU tensor handle is not an address and is not for
//! arithmetic, and handles of other kinds do not mix. Each refused program
//! must fail to compile with the message given; each accepted one must pass.

use agilang_compiler::{hir, SourceFile};

fn errors(text: &str) -> Vec<String> {
    let source = SourceFile::new("kinds.agi", text);
    match hir(&source) {
        Ok(_) => Vec::new(),
        Err(errors) => errors.iter().map(|e| e.render(&source)).collect(),
    }
}

const REFUSED: &[(&str, &str, &str)] = &[
    (
        "physical address read as a CPU address",
        "fn main() -> i64:\n    let p: physaddr = 4096\n    return hw_read64(p)\n",
        "expected `virtaddr`, found `physaddr`",
    ),
    (
        "virtual address loaded into CR3",
        "fn main() -> i64:\n    let v: virtaddr = 4096\n    hw_write_cr3(v)\n    return 0\n",
        "expected `physaddr`, found `virtaddr`",
    ),
    (
        "physical address given to a virtual one",
        "fn main() -> i64:\n    let p: physaddr = 4096\n    let v: virtaddr = p\n    return 0\n",
        "expected `virtaddr`, found `physaddr`",
    ),
    (
        "physical address given to a uintptr",
        "fn main() -> i64:\n    let p: physaddr = 4096\n    let u: uintptr = p\n    return 0\n",
        "expected `uintptr`, found `physaddr`",
    ),
    (
        "physical address made a pointer",
        "fn main() -> i64:\n    let p: physaddr = 4096\n    let q: ptr<i64> = to_ptr(p)\n    return 0\n",
        "use `phys_to_virt` first",
    ),
    (
        "physical and virtual addresses mixed in arithmetic",
        "fn main() -> i64:\n    let p: physaddr = 4096\n    let v: virtaddr = 8192\n    let d = v - p\n    return 0\n",
        "cannot subtract",
    ),
    (
        "virt_to_phys given a physical address",
        "fn main() -> i64:\n    let p: physaddr = 4096\n    let q: physaddr = virt_to_phys(p)\n    return 0\n",
        "`virt_to_phys` takes a `virtaddr`",
    ),
    (
        "GPU tensor handle used in arithmetic",
        "fn main() -> i64:\n    let h = gpu_tensor_new(4)\n    let g = h + 1\n    return 0\n",
        "names a resource",
    ),
    (
        "GPU tensor handle made a pointer",
        "fn main() -> i64:\n    let h = gpu_tensor_new(4)\n    let q: ptr<f32> = to_ptr(h)\n    return 0\n",
        "cannot convert `handle<GpuTensor>`",
    ),
    (
        "GPU tensor handle read as a CPU address",
        "fn main() -> i64:\n    let h = gpu_tensor_new(4)\n    return hw_read64(h)\n",
        "expected `virtaddr`, found `handle<GpuTensor>`",
    ),
    (
        "handle of another kind given to a GPU call",
        "fn main() -> i64:\n    let h: handle<File> = 3\n    gpu_tensor_release(h)\n    return 0\n",
        "expected `handle<GpuTensor>`, found `handle<File>`",
    ),
];

const ACCEPTED: &[(&str, &str)] = &[
    (
        "explicit conversions and same-kind arithmetic",
        "fn main() -> i64:\n    let p: physaddr = 4096\n    let q = p + 8\n    let v: virtaddr = phys_to_virt(q)\n    let back: physaddr = virt_to_phys(v + 8)\n    let gap: i64 = q - p\n    let n: i64 = back\n    return gap + n\n",
    ),
    (
        "a virtual address is a CPU address",
        "fn main() -> i64:\n    let v: virtaddr = 4096\n    let u: uintptr = v\n    let w: virtaddr = u + 8\n    return 0\n",
    ),
    (
        "handles compared and passed on (plain numbers still accepted)",
        "fn main() -> i64:\n    let h = gpu_tensor_new(4)\n    let same = h == h\n    if h <= 0:\n        return 1\n    gpu_tensor_release(h)\n    gpu_tensor_release(7)\n    return 0\n",
    ),
];

#[test]
fn refused_programs() {
    for (what, text, message) in REFUSED {
        let found = errors(text);
        assert!(
            found.iter().any(|e| e.contains(message)),
            "{what}: expected an error with `{message}`, got {found:?}"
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
