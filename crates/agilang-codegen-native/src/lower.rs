//! Lowers typed HIR to Cranelift IR and collects the compiled functions.
//!
//! Scalars live in registers. Lists and structs are blocks of memory that a
//! `Value` points at; they are copied on assignment, in calls and on return,
//! which gives them value semantics. A list is {data, length, capacity, owned}
//! in four 8-byte words, and its elements belong to the scope of the function
//! that created them, exactly as in the C backend.

use crate::kernel::hardware_stub;
use crate::link::{Function, Image, Relocation, Symbol};
use crate::{Arch, Os, Target};
use agilang_diagnostics::Diagnostic;
use agilang_ir::*;
use agilang_source::{SourceFile, Span};
use agilang_types::Type;
use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{
    self, types, AbiParam, Block, ExtFuncData, ExternalName, GlobalValueData, InstBuilder,
    MemFlagsData, Signature, StackSlotData, StackSlotKind, TrapCode, UserExternalName,
    UserFuncName, Value,
};
use cranelift_codegen::isa::{CallConv, OwnedTargetIsa};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_codegen::{binemit::Reloc, isa, Context, RelocTarget};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use std::collections::{HashMap, HashSet};

/// Bytes of zeroed global memory that runtime.agi manages.
mod copy;
mod lists;
mod release;
mod simd;
mod tables;
mod tail;
mod vector;

const STATE_SIZE: u64 = 61440;
const LIST_SIZE: u32 = 32;
const LENGTH: i32 = 8;

pub fn unsupported(message: impl Into<String>, span: Span) -> Diagnostic {
    Diagnostic::error("E4001", message, span)
}

type Res<T> = Result<T, Diagnostic>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ty {
    Void,
    Bool,
    I8,
    I16,
    U8,
    U16,
    I32,
    I64,
    U32,
    U64,
    F32,
    F64,
    Text,
    /// A pointer or the address of a function.
    Pointer,
    Enum(usize),
    List,
    Nested,
    Struct(usize),
}

impl Ty {
    fn is_memory(self) -> bool {
        matches!(self, Ty::List | Ty::Nested | Ty::Struct(_))
    }
    fn is_float(self) -> bool {
        matches!(self, Ty::F32 | Ty::F64)
    }
    fn is_unsigned(self) -> bool {
        matches!(self, Ty::U8 | Ty::U16 | Ty::U32 | Ty::U64 | Ty::Bool)
    }
    fn is_number(self) -> bool {
        self.is_small()
            || matches!(
                self,
                Ty::Bool | Ty::I32 | Ty::I64 | Ty::U32 | Ty::U64 | Ty::F32 | Ty::F64
            )
    }
    /// 8 and 16 bit numbers. Arithmetic runs in 32 bits and then wraps.
    fn is_small(self) -> bool {
        matches!(self, Ty::I8 | Ty::I16 | Ty::U8 | Ty::U16)
    }
    fn ir(self) -> ir::Type {
        match self {
            Ty::Bool | Ty::I8 | Ty::U8 => types::I8,
            Ty::I16 | Ty::U16 => types::I16,
            Ty::I32 | Ty::U32 | Ty::Enum(_) => types::I32,
            Ty::F32 => types::F32,
            Ty::F64 => types::F64,
            _ => types::I64,
        }
    }
}

#[derive(Clone, Copy)]
struct Val {
    v: Value,
    ty: Ty,
}

/// The user's program, or the runtime, whose functions may use raw memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Unit {
    Program,
    Runtime,
}

struct StructLayout {
    /// Name, type, place, and whether it is an array.
    fields: Vec<(String, Ty, i32, bool)>,
    size: u32,
    align: u32,
}

#[derive(Clone, Copy)]
enum Body<'a> {
    Hir(Unit, &'a HirFunction),
    /// Machine code from `stub`.
    Stub(&'a str),
}

struct Module<'a> {
    program: &'a HirProgram,
    runtime: &'a HirProgram,
    target: Target,
    isa: OwnedTargetIsa,
    structs: Vec<StructLayout>,
    struct_ids: HashMap<&'a str, usize>,
    enum_ids: HashMap<&'a str, usize>,
    /// Place of each variable outside functions, after the runtime's memory.
    globals: HashMap<&'a str, (Ty, u32)>,
    /// Words that hold the addresses of functions used as values.
    cells: HashMap<usize, u32>,
    state_size: u32,
    keeping: HashSet<String>,
    queue: Vec<Body<'a>>,
    ids: HashMap<(Unit, String), usize>,
    texts: Vec<Vec<u8>>,
    text_ids: HashMap<String, usize>,
    allocating: HashSet<(Unit, String)>,
    /// Functions that use variables outside functions (lower/release.rs).
    global_users: HashSet<String>,
    quiet: HashSet<String>,
    /// Variables outside functions that hold a number written in the program
    /// and are never changed or lent out: used as the number itself.
    constants: HashMap<String, &'a HirExpr>,
    /// The program starts tasks, so each thread needs runtime memory.
    threaded: bool,
    /// The program opens libraries while it runs.
    loads: bool,
    /// Where the compiler has found the runtime library.
    library: String,
    /// Functions whose self calls became a loop (lower/tail.rs).
    looped: HashMap<String, &'a HirFunction>,
}

fn is_numeric_list(ty: &Type) -> bool {
    matches!(ty, Type::List(inner) if inner.is_numeric() || **inner == Type::Unknown)
}

fn find<'a>(program: &'a HirProgram, name: &str) -> Option<&'a HirFunction> {
    program.functions.iter().find(|f| f.name == name)
}

pub fn lower(
    program: &HirProgram,
    target: Target,
    library: &str,
) -> Result<Image, Vec<Diagnostic>> {
    let source = SourceFile::new("runtime.agi", include_str!("runtime.agi"));
    let runtime = agilang_compiler::hir(&source).unwrap_or_else(|errors| {
        let text: Vec<String> = errors.iter().map(|e| e.render(&source)).collect();
        panic!("runtime.agi does not compile:\n{}", text.join("\n"))
    });
    let mut module = Module {
        program,
        runtime: &runtime,
        target,
        isa: make_isa(target).map_err(|message| vec![unsupported(message, Span::default())])?,
        structs: vec![],
        struct_ids: HashMap::new(),
        enum_ids: program
            .enums
            .iter()
            .enumerate()
            .map(|(i, e)| (e.name.as_str(), i))
            .collect(),
        globals: HashMap::new(),
        cells: HashMap::new(),
        state_size: STATE_SIZE as u32,
        keeping: program.keeping(),
        queue: vec![],
        ids: HashMap::new(),
        texts: vec![],
        text_ids: HashMap::new(),
        allocating: HashSet::new(),
        global_users: HashSet::new(),
        quiet: HashSet::new(),
        constants: HashMap::new(),
        threaded: false,
        loads: false,
        library: library.to_string(),
        looped: HashMap::new(),
    };
    for function in &program.functions {
        walk(&function.body, &mut |e| {
            if let HirExpr::Call { callee, .. } = e {
                module.threaded |= callee_name(callee) == "task_spawn";
            }
        });
    }
    module.layout_structs().map_err(|e| vec![e])?;
    module.find_allocating();
    module.global_users = release::global_users(program);
    module.quiet = program.quiet();
    module
        .quiet
        .extend(program.quiet_try().into_iter().map(|f| format!("try:{f}")));
    module.constants = constant_globals(program);
    for global in &program.globals {
        if target.os == Os::Kernel {
            return Err(vec![unsupported(
                "a kernel has no variables outside functions; keep its data at fixed addresses",
                global.span,
            )]);
        }
        let ty = module.ty(&global.ty, global.span).map_err(|e| vec![e])?;
        module.globals.insert(&global.name, (ty, module.state_size));
        module.state_size += module.size(ty).next_multiple_of(8);
    }
    // Function 0 is the entry stub of a program. It calls rt_start, which
    // never returns. Kernels have their entry code in kernel.rs instead.
    let mut functions = vec![];
    let mut exports = vec![];
    if target.os == Os::Kernel {
        module.check_kernel()?;
        functions.push(stub("rt_syscall", target));
        for (name, _, _) in &KERNEL_FUNCTIONS[..3] {
            exports.push(module.function(Unit::Program, name).unwrap() + 1);
        }
    } else {
        let Some(main) = find(program, "main") else {
            return Err(vec![unsupported(
                "a program needs a `main` function",
                Span::default(),
            )]);
        };
        if !main.params.is_empty() {
            return Err(vec![unsupported("`main` takes no parameters", main.span)]);
        }
        let start = module.function(Unit::Runtime, "rt_start").unwrap() + 1;
        functions.push(entry_stub(target, start));
    }
    let mut errors = vec![];
    let mut frontend = FunctionBuilderContext::new();
    let mut next = 0;
    while next < module.queue.len() {
        match module.queue[next] {
            Body::Stub(name) => functions.push(stub(name, target)),
            Body::Hir(unit, function) => {
                match module.compile(unit, function, next, &mut frontend, &mut errors) {
                    Ok(code) => functions.push(code),
                    // Keep going, so the user sees every problem at once.
                    Err(error) => {
                        errors.push(error);
                        functions.push(Function {
                            code: vec![],
                            relocations: vec![],
                        });
                    }
                }
            }
        }
        next += 1;
    }
    if !errors.is_empty() {
        errors.sort_by_key(|e| (e.span.file, e.span.start));
        errors.dedup();
        return Err(errors);
    }
    // Names for the symbol table, so profilers and debuggers can show them.
    let mut names = vec![if target.os == Os::Kernel {
        "rt_syscall".to_string()
    } else {
        "_start".to_string()
    }];
    names.extend(module.queue.iter().map(|body| match body {
        Body::Stub(name) => (*name).to_string(),
        Body::Hir(Unit::Runtime, f) => f.name.clone(),
        Body::Hir(_, f) => f.name.clone(),
    }));
    Ok(Image {
        functions,
        names,
        texts: module.texts,
        entry: 0,
        state_size: u64::from(module.state_size),
        exports,
        sockets: module.ids.keys().any(|(unit, name)| {
            *unit == Unit::Runtime && matches!(name.as_str(), "sockets_started" | "rt_random_fill")
        }),
        loads: target.os == Os::Linux && module.loads,
    })
}

/// Cranelift's names of the x86-64 extensions that this processor has.
fn host_features() -> Vec<&'static str> {
    #[cfg(target_arch = "x86_64")]
    {
        let all = [
            ("has_popcnt", std::is_x86_feature_detected!("popcnt")),
            ("has_lzcnt", std::is_x86_feature_detected!("lzcnt")),
            ("has_bmi1", std::is_x86_feature_detected!("bmi1")),
            ("has_bmi2", std::is_x86_feature_detected!("bmi2")),
            ("has_sse42", std::is_x86_feature_detected!("sse4.2")),
            ("has_avx", std::is_x86_feature_detected!("avx")),
            ("has_avx2", std::is_x86_feature_detected!("avx2")),
            ("has_fma", std::is_x86_feature_detected!("fma")),
        ];
        all.iter()
            .filter(|(_, yes)| *yes)
            .map(|(name, _)| *name)
            .collect()
    }
    #[cfg(not(target_arch = "x86_64"))]
    vec![]
}

fn make_isa(target: Target) -> Result<OwnedTargetIsa, String> {
    let triple = match (target.arch, target.os) {
        (Arch::Aarch64, Os::MacOs) => "aarch64-apple-darwin",
        (Arch::X86_64, _) => "x86_64-unknown-none",
        (Arch::Aarch64, _) => "aarch64-unknown-none",
    };
    let triple: target_lexicon::Triple = triple.parse().map_err(|_| "bad target")?;
    let mut flags = settings::builder();
    for (name, value) in [
        ("opt_level", "speed"),
        // References are near and relative, so no address table is needed.
        ("is_pic", "false"),
        (
            "enable_verifier",
            if cfg!(debug_assertions) {
                "true"
            } else {
                "false"
            },
        ),
        // Touch each page of a large frame, so an overflow meets the guard
        // page. Windows also requires it to grow the stack.
        ("enable_probestack", "true"),
        ("probestack_strategy", "inline"),
        ("probestack_size_log2", "12"),
    ] {
        flags.set(name, value).map_err(|e| e.to_string())?;
    }
    let mut builder = isa::lookup(triple).map_err(|e| e.to_string())?;
    if target.arch == Arch::X86_64 && !target.os.is_bare() {
        // Every x86-64 CPU made since 2008. Needed for inline floor and ceil.
        for feature in ["has_sse3", "has_ssse3", "has_sse41"] {
            builder.enable(feature).map_err(|e| e.to_string())?;
        }
        // AGILANG_CPU=native (or `build --cpu native`): also what this
        // machine's processor has. The program then needs such a processor.
        if std::env::var("AGILANG_CPU").as_deref() == Ok("native") {
            for feature in host_features() {
                builder.enable(feature).map_err(|e| e.to_string())?;
            }
        }
    }
    builder
        .finish(settings::Flags::new(flags))
        .map_err(|e| e.to_string())
}

fn words(code: &[u32]) -> Vec<u8> {
    code.iter().flat_map(|w| w.to_le_bytes()).collect()
}

fn entry_stub(target: Target, start: usize) -> Function {
    let (code, offset, kind, addend) = match (target.arch, target.os) {
        (Arch::X86_64, Os::Linux) => (
            // mov rdi, rsp; xor ebp, ebp; and rsp, -16; call start; ud2
            vec![
                0x48, 0x89, 0xE7, 0x31, 0xED, 0x48, 0x83, 0xE4, 0xF0, 0xE8, 0, 0, 0, 0, 0x0F, 0x0B,
            ],
            10,
            Reloc::X86CallPCRel4,
            -4,
        ),
        (Arch::X86_64, Os::Windows) => (
            // sub rsp, 40; xor edi, edi; call start; ud2
            vec![
                0x48, 0x83, 0xEC, 0x28, 0x31, 0xFF, 0xE8, 0, 0, 0, 0, 0x0F, 0x0B,
            ],
            7,
            Reloc::X86CallPCRel4,
            -4,
        ),
        (Arch::X86_64, _) => (
            // xor edi, edi; call start; ud2
            vec![0x31, 0xFF, 0xE8, 0, 0, 0, 0, 0x0F, 0x0B],
            3,
            Reloc::X86CallPCRel4,
            -4,
        ),
        (Arch::Aarch64, Os::MacOs) => (
            // dyld calls main(argc, argv): the count is the word before argv,
            // as on Linux. sub x0, x1, 8; bl start; brk
            words(&[0xD100_2020, 0x9400_0000, 0xD420_0000]),
            4,
            Reloc::Arm64Call,
            0,
        ),
        (Arch::Aarch64, _) => (
            // mov x0, sp; bl start; brk
            words(&[0x9100_03E0, 0x9400_0000, 0xD420_0000]),
            4,
            Reloc::Arm64Call,
            0,
        ),
    };
    Function {
        code,
        relocations: vec![Relocation {
            offset,
            kind,
            symbol: Symbol::Function(start),
            addend,
        }],
    }
}

/// The functions a kernel must define: name, takes a number, returns one.
const KERNEL_FUNCTIONS: [(&str, bool, bool); 7] = [
    ("kernel_main", false, false),
    ("kernel_interrupt", true, true),
    ("kernel_task_exit", true, false),
    ("kernel_print", true, false),
    ("kernel_abort", true, false),
    ("kernel_sleep", true, false),
    ("kernel_uptime_ms", false, true),
];

/// Mostly rt_syscall(number, a, b, c, d, e, f) in the C calling convention.
fn stub(name: &str, target: Target) -> Function {
    let code = thread_stub(name, target)
        .or_else(|| hardware_stub(name).map(<[u8]>::to_vec))
        .unwrap_or_else(|| system_call(target));
    Function {
        code,
        relocations: vec![],
    }
}

/// Assembled from the steps that the x86-64 versions show.
const ARM_ENTER: [u32; 29] = [
    0xA9B5_7BFD,
    0xA901_53F3,
    0xA902_5BF5,
    0xA903_63F7,
    0xA904_6BF9,
    0xA905_73FB,
    0x6D06_27E8,
    0x6D07_2FEA,
    0x6D08_37EC,
    0x6D09_3FEE,
    0xF940_0029,
    0xA90A_07E9,
    0x9100_03E9,
    0xF900_0029,
    0xF940_0009,
    0xD63F_0120,
    0xA94A_07E9,
    0xF900_0029,
    0xA941_53F3,
    0xA942_5BF5,
    0xA943_63F7,
    0xA944_6BF9,
    0xA945_73FB,
    0x6D46_27E8,
    0x6D47_2FEA,
    0x6D48_37EC,
    0x6D49_3FEE,
    0xA8CB_7BFD,
    0xD65F_03C0,
];
const ARM_JUMP: [u32; 16] = [
    0xF940_0009,
    0x9100_013F,
    0x9280_0000,
    0xA94A_07E9,
    0xF900_0029,
    0xA941_53F3,
    0xA942_5BF5,
    0xA943_63F7,
    0xA944_6BF9,
    0xA945_73FB,
    0x6D46_27E8,
    0x6D47_2FEA,
    0x6D48_37EC,
    0x6D49_3FEE,
    0xA8CB_7BFD,
    0xD65F_03C0,
];
const ARM_SWITCH: [u32; 24] = [
    0xA9B5_7BFD,
    0xA901_53F3,
    0xA902_5BF5,
    0xA903_63F7,
    0xA904_6BF9,
    0xA905_73FB,
    0x6D06_27E8,
    0x6D07_2FEA,
    0x6D08_37EC,
    0x6D09_3FEE,
    0x9100_03E9,
    0xF900_0009,
    0x9100_003F,
    0xA941_53F3,
    0xA942_5BF5,
    0xA943_63F7,
    0xA944_6BF9,
    0xA945_73FB,
    0x6D46_27E8,
    0x6D47_2FEA,
    0x6D48_37EC,
    0x6D49_3FEE,
    0xA8CB_7BFD,
    0xD65F_03C0,
];

/// Code for threads that AGILANG cannot express.
fn thread_stub(name: &str, target: Target) -> Option<Vec<u8>> {
    let arm = target.arch == Arch::Aarch64;
    Some(match name {
        // rt_clone(flags, stack, parent word, child word, thread register).
        // The new thread takes a function and its argument from its stack.
        "rt_clone" if arm => words(&[
            0xAA03_03E5, // mov x5, x3
            0xAA04_03E3, // mov x3, x4
            0xAA05_03E4, // mov x4, x5
            0xD280_1B88, // mov x8, 220
            0xD400_0001, // svc 0
            0xB500_00C0, // cbnz x0, ret
            0xA940_03E9, // ldp x9, x0, [sp]
            0x9100_43FF, // add sp, sp, 16
            0xAA1F_03FD, // mov x29, xzr
            0xD63F_0120, // blr x9
            0xD420_0000, // brk
            0xD65F_03C0, // ret
        ]),
        "rt_clone" if target.os == Os::Linux => vec![
            0x49, 0x89, 0xCA, // mov r10, rcx
            0xB8, 56, 0, 0, 0, // mov eax, 56
            0x0F, 0x05, // syscall
            0x85, 0xC0, 0x75, 8, // test eax, eax; jnz ret
            0x31, 0xED, 0x58, 0x5F, // xor ebp, ebp; pop rax; pop rdi
            0xFF, 0xD0, 0x0F, 0x0B, // call rax; ud2
            0xC3, // ret
        ],
        // Called by Windows with the address of a function and its argument:
        // sub rsp, 40; mov rdi, [rcx + 8]; call [rcx]; ud2
        "rt_thread_entry" if target.os == Os::Windows => vec![
            0x48, 0x83, 0xEC, 0x28, 0x48, 0x8B, 0x79, 0x08, 0xFF, 0x11, 0x0F, 0x0B,
        ],
        "rt_set_block" if arm => words(&[0xD51B_D040, 0xD65F_03C0]), // msr tpidr_el0, x0
        "rt_task_state" if arm => words(&[0xD53B_D040, 0xD65F_03C0]), // mrs x0, tpidr_el0
        // Saves the registers that calls keep, then the word at `at`; puts the
        // stack pointer there and calls the function value `f`.
        // rt_enter(f, at) returns what f returned, and rt_jump(at) makes the
        // newest rt_enter return -1.
        "rt_enter" if arm => words(&ARM_ENTER),
        "rt_jump" if arm => words(&ARM_JUMP),
        // rt_switch(old, new): keeps this stack pointer at old, goes on at new.
        "rt_switch" if arm => words(&ARM_SWITCH),
        "rt_enter" => vec![
            0x53, 0x55, 0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57, // push rbx .. r15
            0xFF, 0x36, 0x56, // push [rsi]; push rsi
            0x48, 0x89, 0x26, // mov [rsi], rsp
            0x48, 0x83, 0xEC, 0x08, // sub rsp, 8
            0xFF, 0x17, // call [rdi]
            0x48, 0x83, 0xC4, 0x08, // add rsp, 8
            0x5E, 0x8F, 0x06, // pop rsi; pop [rsi]
            0x41, 0x5F, 0x41, 0x5E, 0x41, 0x5D, 0x41, 0x5C, 0x5D, 0x5B, 0xC3, // pop .., ret
        ],
        "rt_jump" => vec![
            0x48, 0x8B, 0x27, // mov rsp, [rdi]
            0x5E, 0x8F, 0x06, // pop rsi; pop [rsi]
            0x48, 0xC7, 0xC0, 0xFF, 0xFF, 0xFF, 0xFF, // mov rax, -1
            0x41, 0x5F, 0x41, 0x5E, 0x41, 0x5D, 0x41, 0x5C, 0x5D, 0x5B, 0xC3,
        ],
        "rt_switch" => {
            let windows = target.os == Os::Windows;
            let mut code = vec![0x53, 0x55, 0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57];
            if windows {
                // push gs:[8]; push gs:[16]: the limits of the stack
                code.extend([0x65, 0xFF, 0x34, 0x25, 8, 0, 0, 0]);
                code.extend([0x65, 0xFF, 0x34, 0x25, 16, 0, 0, 0]);
            }
            code.extend([0x48, 0x89, 0x27, 0x48, 0x89, 0xF4]); // mov [rdi], rsp; mov rsp, rsi
            if windows {
                code.extend([0x65, 0x8F, 0x04, 0x25, 16, 0, 0, 0]);
                code.extend([0x65, 0x8F, 0x04, 0x25, 8, 0, 0, 0]);
            }
            code.extend([
                0x41, 0x5F, 0x41, 0x5E, 0x41, 0x5D, 0x41, 0x5C, 0x5D, 0x5B, 0xC3,
            ]);
            code
        }
        // Not reached on the other targets.
        "rt_clone" | "rt_thread_entry" | "rt_set_block" => vec![0x0F, 0x0B],
        _ => return None,
    })
}

fn system_call(target: Target) -> Vec<u8> {
    match (target.arch, target.os) {
        // mov rax, rdi; mov rdi, rsi; mov rsi, rdx; int 128
        (Arch::X86_64, Os::Agi) => vec![
            0x48, 0x89, 0xF8, 0x48, 0x89, 0xF7, 0x48, 0x89, 0xD6, 0xCD, 0x80, 0xC3,
        ],
        (Arch::X86_64, Os::Linux) => vec![
            0x48, 0x89, 0xF8, 0x48, 0x89, 0xF7, 0x48, 0x89, 0xD6, 0x48, 0x89, 0xCA, 0x4D, 0x89,
            0xC2, 0x4D, 0x89, 0xC8, 0x4C, 0x8B, 0x4C, 0x24, 0x08, 0x0F, 0x05, 0xC3,
        ],
        (Arch::X86_64, _) => vec![0x0F, 0x0B],
        (Arch::Aarch64, _) => {
            let mut code = vec![0xAA00_03E8]; // mov x8, x0
            code.extend((0..6).map(|i| 0xAA00_03E0 | ((i + 1) << 16) | i));
            code.extend([0xD400_0001, 0xD65F_03C0]); // svc 0; ret
            words(&code)
        }
    }
}

/// Runtime function behind each builtin that is a plain call.
/// Functions on the tape of the runtime library, and their numbers there.
fn training_operation(builtin: &str) -> Option<(&'static str, i64)> {
    const OPERATIONS: &[&str] = &[
        "add",
        "sub",
        "mul",
        "matmul",
        "relu",
        "mean",
        "transpose",
        "softmax",
        "log_softmax",
        "sigmoid",
        "tanh",
        "silu",
        "gelu_tanh",
        "exp",
        "log",
        "reciprocal",
        "rsqrt",
        "linear",
        "mean_last",
        "layer_norm",
        "rms_norm",
        "causal_attention",
        "embedding",
        "mse",
        "div",
        "unsqueeze",
        "squeeze",
        "repeat_interleave",
        "cat",
        "stack",
        "gqa",
    ];
    const CONTROLS: &[&str] = &[
        "backward",
        "zero_grad",
        "reset",
        "adamw",
        "release",
        "matmul_backend",
        "matmul_mode",
        "nvidia_count",
        "cuda_count",
    ];
    let name = builtin.strip_prefix("ad_")?;
    let number = |list: &[&str]| list.iter().position(|n| *n == name).map(|i| i as i64 + 1);
    number(OPERATIONS)
        .map(|n| ("rt_ad_op", n))
        .or_else(|| number(CONTROLS).map(|n| ("rt_ad_control", n)))
}

fn runtime_name(builtin: &str) -> Option<&'static str> {
    Some(match builtin {
        "gpu_tensor_new" => "rt_gpu_new",
        "gpu_tensor_write" => "rt_gpu_write",
        "gpu_tensor_write_strided" => "rt_gpu_write_strided",
        "gpu_tensor_read_into" => "rt_gpu_read_into",
        "gpu_tensor_matmul" => "rt_gpu_matmul",
        "gpu_tensor_release" => "rt_gpu_release",
        "gpu_tensor_count" => "rt_gpu_count",
        "gpu_tensor_status" => "rt_gpu_status",
        "gpu_tensor_fill" => "rt_gpu_fill",
        "gpu_tensor_axpy" => "rt_gpu_axpy",
        "gpu_tensor_adamw" => "rt_gpu_adamw",
        "gpu_tensor_kernel" => "rt_gpu_kernel",
        "http_download" => "rt_http_download",
        "file_cache_configure" => "rt_cache_configure",
        "file_cache_clear" => "rt_cache_clear",
        "file_cache_hits" => "rt_cache_hits",
        "file_cache_bytes" => "rt_cache_bytes",
        "sys_memory" => "rt_sys_memory",
        "arena_read_u8" => "rt_arena_read",
        "arena_write_u8" => "rt_arena_write",
        "voice_storage_available" => "rt_voice_available",
        "vec_dot" => "rt_vec_dot",
        "vec_dot32" => "rt_vec_dot32",
        "vec_add" | "vec_axpy" => "rt_vec_add",
        "vec_add32" => "rt_vec_add32",
        "cpu_count" => "rt_cpu_count",
        "tensor_pack" => "rt_tensor_pack",
        "tensor_bytes" => "rt_tensor_bytes",
        "tensor_get" => "rt_tensor_get",
        "tensor_matvec" => "rt_tensor_matvec",
        "tensor_release" => "rt_tensor_release",
        "tensor_softmax" => "rt_tensor_softmax",
        "tensor_log_softmax" => "rt_tensor_log_softmax",
        "tensor_cross_entropy" => "rt_tensor_cross_entropy",
        "audio_open_input" => "rt_audio_open_input",
        "audio_open_output" => "rt_audio_open_output",
        "audio_read_frames" => "rt_audio_read_frames",
        "audio_read_nonblocking" => "rt_audio_read_nonblocking",
        "audio_wait_frames" => "rt_audio_wait_frames",
        "audio_write_frames" => "rt_audio_write_frames",
        "audio_position" => "rt_audio_position",
        "audio_stop" => "rt_audio_stop",
        "audio_close" => "rt_audio_close",
        "ad_variable" => "rt_ad_variable",
        "ad_cross_entropy" => "rt_ad_cross_entropy",
        "ad_read" => "rt_ad_read",
        "ad_grad" => "rt_ad_grad",
        "ad_gpu_weights" => "rt_ad_gpu_weights",
        "ad_next" => "rt_ad_next",
        "ad_state_save" => "rt_ad_state_save",
        "ad_state_load" => "rt_ad_state_load",
        "ad_step" => "rt_ad_step",
        "ad_gpu_linear" => "rt_ad_gpu_linear",
        "ad_gpu_step" => "rt_ad_gpu_step",
        "ad_loader" => "rt_ad_loader",
        "ad_rewind" => "rt_ad_rewind",
        "ad_narrow" => "rt_ad_narrow",
        "ad_dropout" => "rt_ad_dropout",
        "ad_gather" => "rt_ad_gather",
        "ad_permute" => "rt_ad_permute",
        "ad_reshape" => "rt_ad_reshape",
        "ad_expand" => "rt_ad_expand",
        "exp" => "rt_exp",
        "exp2" => "rt_exp2",
        "ln" => "rt_ln",
        "log" => "rt_log",
        "log2" => "rt_log2",
        "log10" => "rt_log10",
        "pow" => "rt_pow",
        "sin" => "rt_sin",
        "cos" => "rt_cos",
        "tan" => "rt_tan",
        "asin" => "rt_asin",
        "acos" => "rt_acos",
        "atan" => "rt_atan",
        "atan2" => "rt_atan2",
        "cbrt" => "rt_cbrt",
        "hypot" => "rt_hypot",
        "round" => "rt_round",
        "sign" => "rt_sign",
        "min" => "rt_min",
        "max" => "rt_max",
        "clamp" => "rt_clamp",
        "to_i64" => "rt_to_i64",
        "str_len_bytes" => "rt_length",
        "arg_count" => "rt_arg_count",
        "arg" => "rt_arg",
        "env" => "rt_env",
        "env_int" => "rt_env_int",
        "stdin_eof" => "rt_stdin_eof",
        "read_line" => "rt_read_line",
        "monotonic_ns" => "rt_monotonic_ns",
        "sleep_ms" => "rt_sleep_ms",
        "sleep_ms_checked" => "rt_sleep_ms_checked",
        "file_exists" => "rt_file_exists",
        "file_size" => "rt_file_size",
        "file_rename" => "rt_file_rename",
        "task_spawn" => "rt_task_spawn",
        "task_join" => "rt_task_join",
        "chan_new" => "rt_chan_new",
        "chan_try_send" => "rt_chan_try_send",
        "chan_try_recv" => "rt_chan_try_recv",
        "chan_close" => "rt_chan_close",
        "atomic_load" => "rt_atomic_load",
        "atomic_store" => "rt_atomic_store",
        "atomic_add" => "rt_atomic_add",
        "net_listen" => "rt_net_listen",
        "net_port" => "rt_net_port",
        "net_accept" => "rt_net_accept",
        "net_connect" => "rt_net_connect",
        "net_timeout_ms" => "rt_net_timeout_ms",
        "net_status" => "rt_net_status",
        "net_wait" => "rt_net_wait",
        "net_wait_many" => "rt_net_wait_many",
        "net_recv" => "rt_net_recv",
        "net_lookup" => "rt_net_lookup",
        "net_read" => "rt_net_read",
        "net_write" => "rt_net_write",
        "random_fill" => "rt_random_fill",
        "net_send" => "rt_net_send",
        "net_close" => "rt_net_close",
        "co_new" => "rt_co_new",
        "co_part" => "rt_co_part",
        "co_resume" => "rt_co_resume",
        "co_yield" => "rt_co_yield",
        "co_current" => "rt_co_current",
        "co_adopt" => "rt_co_adopt",
        "co_drop" => "rt_co_drop",
        "mem_alloc" => "rt_mem_alloc",
        "mem_resize" => "rt_mem_resize",
        "mem_free" => "rt_mem_free",
        "mem_copy" => "rt_mem_copy",
        "mem_fill" => "rt_mem_fill",
        "text_at" => "rt_text_at",
        "text_span" => "rt_text_span",
        "text_copy" => "rt_text_copy",
        "mem_stats" => "rt_mem_stats",
        "mem_trim" => "rt_mem_trim",
        "region_begin" => "rt_region_begin",
        "region_switch" => "rt_region_switch",
        "region_free" => "rt_region_free",
        "float_bits" => "rt_float_bits",
        "bits_float" => "rt_bits_float",
        "unix_time_ns" => "rt_unix_time_ns",
        "process_exit" => "rt_process_exit",
        "file_remove" => "rt_file_remove",
        "stream_standard" => "standard",
        "stream_open" => "rt_stream_open",
        "stream_read" => "rt_stream_read",
        "stream_write" => "rt_stream_write",
        "stream_seek" => "seek",
        "stream_close" => "rt_stream_close",
        "stream_sync" => "rt_stream_sync",
        _ => return None,
    })
}

/// Builtins that only make sense under Linux or Windows.
fn needs_system(name: &str) -> bool {
    matches!(
        name,
        "arg_count"
            | "arg"
            | "env"
            | "env_int"
            | "stdin_eof"
            | "read_line"
            | "unix_time_ns"
            | "random_fill"
            | "sys_memory"
            | "cpu_count"
            | "http_download"
            | "gz_decompress"
            | "bz2_decompress"
    ) || [
        "file_", "stream_", "net_", "task_", "chan_", "atomic_", "co_", "gpu_", "agidb_", "ad_",
        "audio_", "voice_", "tensor_", "arena_", "vec_",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix))
}

/// Builtins that return a list. The runtime fills the block it is given.
fn runtime_list_name(builtin: &str) -> Option<&'static str> {
    Some(match builtin {
        "list_new" => "rt_list_new",
        "str_bytes" => "rt_str_bytes",
        "file_read_bytes" => "rt_file_read_bytes",
        "gpu_tensor_read" => "rt_gpu_read",
        "gpu_matmul" => "rt_matmul",
        "voice_seal" => "rt_voice_seal",
        "voice_unseal" => "rt_voice_unseal",
        "file_read_bytes_at" => "rt_file_read_bytes_at",
        "file_read_f32le" => "rt_file_read_f32le",
        _ => return None,
    })
}

fn statistic_name(builtin: &str) -> Option<&'static str> {
    Some(match builtin {
        "sum" => "rt_sum",
        "product" => "rt_product",
        "mean" => "rt_mean",
        "variance" => "rt_variance",
        "stddev" => "rt_stddev",
        "median" => "rt_median",
        "mode" => "rt_mode",
        "quantile" => "rt_quantile",
        "percentile" => "rt_percentile",
        _ => return None,
    })
}

/// Builtins that never create text or lists. Unknown names count as creating.
fn never_allocates(name: &str) -> bool {
    !matches!(
        name,
        "@call"
            | "@try"
            | "@own"
            | "@box"
            | "@closure"
            | "co_new"
            | "co_part"
            | "co_resume"
            | "co_adopt"
            | "text_at"
            | "text_span"
            | "text_copy"
            | "region_switch"
            | "region_free"
            | "to_string"
            | "append"
            | "str_from_bytes"
            | "read_line"
            | "env"
            | "env_int"
            | "net_recv"
            | "net_lookup"
    ) && runtime_list_name(name).is_none()
}

/// Names of the variables whose address a function takes.
fn placed(body: &[HirStmt]) -> HashSet<&str> {
    let mut names = HashSet::new();
    walk(body, &mut |e| {
        if let HirExpr::Call { callee, args, .. } = e {
            if let ("@address", [HirExpr::Identifier(name, _, _)]) =
                (callee_name(callee), &args[..])
            {
                names.insert(name.as_str());
            }
        }
    });
    names
}

/// Whether the statements assign to the variable (or a place in it), or hand
/// it to a special call that could change it or keep its address.
fn changes(body: &[HirStmt], name: &str) -> bool {
    fn root(e: &HirExpr) -> Option<&str> {
        match e {
            HirExpr::Identifier(n, ..) => Some(n),
            HirExpr::Index { object, .. } | HirExpr::MemberAccess { object, .. } => root(object),
            _ => None,
        }
    }
    fn assigns(body: &[HirStmt], name: &str) -> bool {
        body.iter().any(|stmt| match stmt {
            HirStmt::Assign { target, .. } => root(target) == Some(name),
            HirStmt::Let { name: n, .. } => n == name,
            HirStmt::If {
                then_body,
                else_body,
                ..
            } => assigns(then_body, name) || assigns(else_body, name),
            HirStmt::While { body, .. } | HirStmt::ForIn { body, .. } => assigns(body, name),
            HirStmt::Match { arms, .. } => arms.iter().any(|a| assigns(&a.body, name)),
            _ => false,
        })
    }
    let mut lent = false;
    walk(body, &mut |e| {
        if let HirExpr::Call { callee, args, .. } = e {
            // `@` built-ins take the place itself; a method changes the
            // object (or a struct field of it) that it is called on.
            if args.iter().any(|a| {
                root(a) == Some(name)
                    && (callee_name(callee).starts_with('@') || matches!(a.ty(), Type::Struct(_)))
            }) {
                lent = true;
            }
            // Growing or shrinking a list in the struct changes the struct's
            // copy of the list: the callee needs a copy of its own, or the
            // caller would see the new length (the C backend copies too;
            // AGMEM-016I-07A).
            if matches!(
                callee_name(callee),
                "append"
                    | "insert"
                    | "push"
                    | "pop"
                    | "remove"
                    | "clear"
                    | "extend"
                    | "list_push"
                    | "list_pop"
                    | "list_insert"
                    | "list_remove"
                    | "list_clear"
                    | "list_extend"
                    | "list_truncate"
                    | "list_resize"
            ) && args.first().is_some_and(|a| root(a) == Some(name))
            {
                lent = true;
            }
        }
    });
    lent || assigns(body, name)
}

/// Globals with a literal number or truth value that no function assigns,
/// takes the address of, or boxes.
fn constant_globals(program: &HirProgram) -> HashMap<String, &HirExpr> {
    let mut changed: HashSet<&str> = HashSet::new();
    fn root(e: &HirExpr) -> Option<&str> {
        match e {
            HirExpr::Identifier(name, ..) => Some(name),
            HirExpr::Index { object, .. } | HirExpr::MemberAccess { object, .. } => root(object),
            _ => None,
        }
    }
    fn assigned<'a>(body: &'a [HirStmt], out: &mut HashSet<&'a str>) {
        for stmt in body {
            match stmt {
                HirStmt::Assign { target, .. } => {
                    if let Some(name) = root(target) {
                        out.insert(name);
                    }
                }
                HirStmt::If {
                    then_body,
                    else_body,
                    ..
                } => {
                    assigned(then_body, out);
                    assigned(else_body, out);
                }
                HirStmt::While { body, .. } | HirStmt::ForIn { body, .. } => assigned(body, out),
                HirStmt::Match { arms, .. } => arms.iter().for_each(|a| assigned(&a.body, out)),
                _ => {}
            }
        }
    }
    for function in &program.functions {
        assigned(&function.body, &mut changed);
        walk(&function.body, &mut |e| {
            if let HirExpr::Call { callee, args, .. } = e {
                if callee_name(callee).starts_with('@') {
                    for arg in args {
                        if let Some(name) = root(arg) {
                            changed.insert(name);
                        }
                    }
                }
            }
        });
    }
    program
        .globals
        .iter()
        .filter(|g| !changed.contains(g.name.as_str()))
        .filter(|g| match &g.value {
            HirExpr::Integer(_, ty, _) => !matches!(ty, Type::Pointer(_)),
            HirExpr::Float(..) | HirExpr::Bool(..) => true,
            _ => false,
        })
        .map(|g| (g.name.clone(), &g.value))
        .collect()
}

/// Calls `visit` for the expression and each one inside it.
fn walk_expr<'a>(e: &'a HirExpr, visit: &mut dyn FnMut(&'a HirExpr)) {
    visit(e);
    match e {
        HirExpr::ListLiteral(items, _, _) => items.iter().for_each(|i| walk_expr(i, visit)),
        HirExpr::ObjectLiteral(items, _, _) => items.iter().for_each(|(_, i)| walk_expr(i, visit)),
        HirExpr::MemberAccess { object, .. } => walk_expr(object, visit),
        HirExpr::Index { object, index, .. } => {
            walk_expr(object, visit);
            walk_expr(index, visit);
        }
        HirExpr::Call { args, .. } => args.iter().for_each(|a| walk_expr(a, visit)),
        HirExpr::Binary { left, right, .. } => {
            walk_expr(left, visit);
            walk_expr(right, visit);
        }
        _ => {}
    }
}

/// Calls `visit` for each expression under the statements.
fn walk<'a>(stmts: &'a [HirStmt], visit: &mut dyn FnMut(&'a HirExpr)) {
    fn expr<'a>(e: &'a HirExpr, visit: &mut dyn FnMut(&'a HirExpr)) {
        walk_expr(e, visit)
    }
    for stmt in stmts {
        match stmt {
            HirStmt::Let { value, .. } | HirStmt::Expr(value) => expr(value, visit),
            HirStmt::Assign { target, value, .. } => {
                expr(target, visit);
                expr(value, visit);
            }
            HirStmt::Return { value, .. } => value.iter().for_each(|v| expr(v, visit)),
            HirStmt::If {
                condition,
                then_body,
                else_body,
                ..
            } => {
                expr(condition, visit);
                walk(then_body, visit);
                walk(else_body, visit);
            }
            HirStmt::Match { subject, arms, .. } => {
                expr(subject, visit);
                arms.iter().for_each(|arm| walk(&arm.body, visit));
            }
            HirStmt::While {
                condition, body, ..
            } => {
                expr(condition, visit);
                walk(body, visit);
            }
            HirStmt::ForIn { iterable, body, .. } => {
                expr(iterable, visit);
                walk(body, visit);
            }
            HirStmt::Break { .. } | HirStmt::Continue { .. } => {}
        }
    }
}

/// Functions that runtime.agi only declares and `stub` writes.
fn is_stub(name: &str) -> bool {
    matches!(
        name,
        "rt_syscall"
            | "rt_clone"
            | "rt_set_block"
            | "rt_thread_entry"
            | "rt_enter"
            | "rt_jump"
            | "rt_switch"
    ) || hardware_stub(name).is_some()
}

fn callee_name(callee: &HirExpr) -> &str {
    match callee {
        HirExpr::Identifier(name, _, _) => name,
        _ => "",
    }
}

impl<'a> Module<'a> {
    fn unit(&self, unit: Unit) -> &'a HirProgram {
        match unit {
            Unit::Program => self.program,
            Unit::Runtime => self.runtime,
        }
    }

    /// Queue index of a function, adding it to the program if it is new.
    fn function(&mut self, unit: Unit, name: &str) -> Option<usize> {
        if let Some(&id) = self.ids.get(&(unit, name.to_string())) {
            return Some(id);
        }
        let function = find(self.unit(unit), name)?;
        let body = if unit == Unit::Runtime && is_stub(name) {
            // Borrow the name from the declaration in runtime.agi.
            Body::Stub(&function.name)
        } else {
            Body::Hir(unit, function)
        };
        self.queue.push(body);
        self.ids
            .insert((unit, name.to_string()), self.queue.len() - 1);
        Some(self.queue.len() - 1)
    }

    /// Index of constant data that is no text.
    fn bytes(&mut self, name: &str, bytes: Vec<u8>) -> usize {
        // Texts of programs cannot hold a zero, so the names never meet.
        let key = format!("{name}\0");
        if let Some(&id) = self.text_ids.get(&key) {
            return id;
        }
        self.texts.push(bytes);
        self.text_ids.insert(key, self.texts.len() - 1);
        self.texts.len() - 1
    }

    fn text(&mut self, text: &str) -> usize {
        if let Some(&id) = self.text_ids.get(text) {
            return id;
        }
        let mut bytes = text.as_bytes().to_vec();
        bytes.push(0);
        self.texts.push(bytes);
        self.text_ids.insert(text.to_string(), self.texts.len() - 1);
        self.texts.len() - 1
    }

    fn ty(&self, ty: &Type, span: Span) -> Res<Ty> {
        Ok(match ty {
            Type::I8 => Ty::I8,
            Type::I16 => Ty::I16,
            Type::U8 => Ty::U8,
            Type::U16 => Ty::U16,
            Type::I32 => Ty::I32,
            Type::I64 | Type::Handle(_) => Ty::I64,
            Type::U32 => Ty::U32,
            Type::U64 | Type::UIntPtr | Type::PhysAddr | Type::VirtAddr => Ty::U64,
            Type::F32 => Ty::F32,
            Type::F64 => Ty::F64,
            Type::Bool => Ty::Bool,
            Type::String => Ty::Text,
            Type::Void => Ty::Void,
            Type::Pointer(_) | Type::Function(_) => Ty::Pointer,
            Type::Optional(inner) => self.ty(inner, span)?,
            _ if is_numeric_list(ty) => Ty::List,
            Type::List(inner) if is_numeric_list(inner) => Ty::Nested,
            Type::Struct(name) if self.struct_ids.contains_key(name.as_str()) => {
                Ty::Struct(self.struct_ids[name.as_str()])
            }
            Type::Enum(name) if self.enum_ids.contains_key(name.as_str()) => {
                Ty::Enum(self.enum_ids[name.as_str()])
            }
            other => {
                return Err(unsupported(
                    format!("the native backend does not support values of type `{other:?}` yet"),
                    span,
                ));
            }
        })
    }

    fn size(&self, ty: Ty) -> u32 {
        match ty {
            Ty::Struct(id) => self.structs[id].size,
            Ty::List | Ty::Nested => LIST_SIZE,
            _ => 8,
        }
    }

    /// Size and alignment in memory, as C lays out the same type.
    fn layout(&self, ty: Ty) -> (u32, u32) {
        match ty {
            Ty::Struct(id) => (self.structs[id].size, self.structs[id].align),
            Ty::List | Ty::Nested => (LIST_SIZE, 8),
            ty => (ty.ir().bytes(), ty.ir().bytes()),
        }
    }

    /// Structs may use others that are declared later, so retry until done.
    fn layout_structs(&mut self) -> Res<()> {
        let mut waiting: Vec<&HirStruct> = self.program.structs.iter().collect();
        while !waiting.is_empty() {
            let mut later = vec![];
            let mut problem = None;
            for decl in &waiting {
                let mut fields = vec![];
                let (mut size, mut align) = (0, 1);
                let mut result = Ok(());
                for field in &decl.fields {
                    match self.ty(&field.ty, field.span) {
                        Ok(ty) => {
                            let (bytes, needs) = self.layout(ty);
                            let array = field.count > 0;
                            let bytes = bytes * if array { field.count as u32 } else { 1 };
                            align = align.max(needs);
                            if decl.union {
                                fields.push((field.name.clone(), ty, 0, array));
                                size = size.max(bytes);
                                continue;
                            }
                            size = u32::next_multiple_of(size, needs);
                            fields.push((field.name.clone(), ty, size as i32, array));
                            size += bytes;
                        }
                        Err(error) => {
                            result = Err(error);
                            break;
                        }
                    }
                }
                match result {
                    Ok(()) => {
                        self.struct_ids.insert(&decl.name, self.structs.len());
                        self.structs.push(StructLayout {
                            fields,
                            size: size.max(1).next_multiple_of(align),
                            align,
                        });
                    }
                    Err(error) => {
                        problem.get_or_insert(error);
                        later.push(*decl);
                    }
                }
            }
            if later.len() == waiting.len() {
                return Err(problem.unwrap());
            }
            waiting = later;
        }
        Ok(())
    }

    /// Functions that may create text or lists, directly or through calls.
    /// They release what they created on return; the others skip that work.
    fn find_allocating(&mut self) {
        loop {
            let before = self.allocating.len();
            for function in &self.program.functions {
                let mut allocates = false;
                walk(&function.body, &mut |e| match e {
                    HirExpr::ListLiteral(..) => allocates = true,
                    HirExpr::ObjectLiteral(_, ty, _) if !matches!(ty, Type::Struct(_)) => {
                        allocates = true;
                    }
                    HirExpr::Binary {
                        op: HirBinaryOp::Add,
                        left,
                        ..
                    } if *left.ty() == Type::String => allocates = true,
                    HirExpr::Call { callee, .. } => {
                        let name = callee_name(callee);
                        allocates |= if find(self.program, name).is_some() {
                            self.allocating.contains(&(Unit::Program, name.to_string()))
                        } else {
                            !never_allocates(name)
                        };
                    }
                    _ => {}
                });
                // Returning a borrowed list copies it.
                if allocates || is_numeric_list(&function.return_type) {
                    self.allocating
                        .insert((Unit::Program, function.name.clone()));
                }
            }
            if self.allocating.len() == before {
                return;
            }
        }
    }

    /// Checks that a kernel defines what kernel.rs and the runtime call.
    fn check_kernel(&self) -> Result<(), Vec<Diagnostic>> {
        let mut errors = vec![];
        for (name, takes, returns) in KERNEL_FUNCTIONS {
            let expected = format!(
                "a kernel needs `fn {name}({}) -> {}`",
                if takes { "value: i64" } else { "" },
                if returns { "i64" } else { "void" }
            );
            let Some(function) = find(self.program, name) else {
                errors.push(unsupported(expected, Span::default()));
                continue;
            };
            let params: Vec<&Type> = function.params.iter().map(|p| &p.ty).collect();
            let good_params = params == if takes { vec![&Type::I64] } else { vec![] };
            let wanted = if returns { Type::I64 } else { Type::Void };
            if !good_params || function.return_type != wanted {
                errors.push(unsupported(expected, function.span));
            }
        }
        // It runs between any two instructions of a task, whose unfinished
        // allocations it must not disturb.
        if self
            .allocating
            .contains(&(Unit::Program, "kernel_interrupt".into()))
        {
            errors.push(unsupported(
                "`kernel_interrupt` must not create text or lists, also not through functions it calls",
                find(self.program, "kernel_interrupt").unwrap().span,
            ));
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }

    fn signature(&self, function: &HirFunction) -> Res<(Signature, Vec<Ty>, Ty)> {
        let params = function.params.iter().map(|p| &p.ty);
        self.signature_of(params, &function.return_type, function.span)
    }

    fn signature_of<'t>(
        &self,
        types: impl Iterator<Item = &'t Type>,
        result: &Type,
        span: Span,
    ) -> Res<(Signature, Vec<Ty>, Ty)> {
        let mut signature = Signature::new(CallConv::SystemV);
        let result = self.ty(result, span)?;
        if result.is_memory() {
            signature.params.push(AbiParam::new(types::I64));
        } else if result != Ty::Void {
            signature.returns.push(AbiParam::new(result.ir()));
        }
        let mut params = vec![];
        for ty in types {
            let ty = self.ty(ty, span)?;
            signature.params.push(AbiParam::new(ty.ir()));
            params.push(ty);
        }
        Ok((signature, params, result))
    }

    fn compile(
        &mut self,
        unit: Unit,
        function: &'a HirFunction,
        index: usize,
        frontend: &mut FunctionBuilderContext,
        errors: &mut Vec<Diagnostic>,
    ) -> Res<Function> {
        let isa = self.isa.clone();
        let (signature, params, result) = self.signature(function)?;
        let mut context = Context::new();
        context.func =
            ir::Function::with_name_signature(UserFuncName::user(9, index as u32), signature);
        let scoped = unit == Unit::Program
            && self
                .allocating
                .contains(&(unit, function.name.clone()))
            && !self.keeping.contains(&function.name)
            // Text and lists inside a returned struct belong to the caller.
            && !matches!(result, Ty::Struct(_) | Ty::Nested | Ty::Pointer);
        // Self calls at the end of returns become a loop (lower/tail.rs),
        // in functions that give no memory back when they return.
        let allocates = self.allocating.contains(&(unit, function.name.clone()));
        let looped = (unit == Unit::Program && !scoped && !allocates)
            .then(|| tail::tail_loop(function))
            .flatten();
        let function: &'a HirFunction = match looped {
            Some(f) => {
                let f: &'a HirFunction = Box::leak(Box::new(f));
                self.looped.insert(f.name.clone(), f);
                f
            }
            None => function,
        };
        let names: Vec<String> = function.params.iter().map(|p| p.name.clone()).collect();
        let mut lowering = Lowering {
            b: FunctionBuilder::new(&mut context.func, frontend),
            fresh: agilang_codegen_c::fresh_list_locals(&names, &function.body),
            placed: placed(&function.body),
            unread: vector::only_read(function, &vector::steady_lists(function)),
            steady: vector::steady_lists(function),
            parts: HashMap::new(),
            headers: HashMap::new(),
            pushes: HashMap::new(),
            module: self,
            unit,
            result,
            result_block: None,
            mark: None,
            loops: vec![],
            exit: None,
            marks: vec![],
            name: &function.name,
            depth: 0,
            scopes: vec![HashMap::new()],
            functions: HashMap::new(),
            errors,
        };
        lowering.function(function, &params, scoped);
        lowering.b.seal_all_blocks();
        lowering.b.finalize(isa.frontend_config());
        if !errors.is_empty() {
            return Ok(Function {
                code: vec![],
                relocations: vec![],
            });
        }
        let compiled = context
            .compile(&*isa, &mut ControlPlane::default())
            .map_err(|e| {
                unsupported(
                    format!(
                        "internal error compiling `{}`: {:?}",
                        function.name, e.inner
                    ),
                    function.span,
                )
            })?;
        let code = compiled.code_buffer().to_vec();
        let relocs = compiled.buffer.relocs().to_vec();
        let mut relocations = vec![];
        for reloc in relocs {
            let RelocTarget::ExternalName(ExternalName::User(name)) = reloc.target else {
                return Err(unsupported(
                    format!(
                        "internal error: `{}` needs {:?}",
                        function.name, reloc.target
                    ),
                    function.span,
                ));
            };
            let name = &context.func.params.user_named_funcs()[name];
            let id = name.index as usize;
            relocations.push(Relocation {
                offset: reloc.offset,
                kind: reloc.kind,
                symbol: match name.namespace {
                    0 => Symbol::Function(id + 1),
                    1 => Symbol::Text(id),
                    2 => Symbol::State,
                    4 => Symbol::Heap,
                    _ => Symbol::Import(id),
                },
                addend: reloc.addend,
            });
        }
        Ok(Function { code, relocations })
    }
}

#[derive(Clone, Copy)]
enum Local {
    Scalar(Variable, Ty),
    Memory(ir::StackSlot, Ty),
    /// The object of a method, which belongs to the caller.
    Object(Variable, Ty),
    /// A number, text or pointer whose address the function takes.
    Placed(ir::StackSlot, Ty),
    Global(u32, Ty),
}

struct Lowering<'f, 'm, 'a> {
    b: FunctionBuilder<'f>,
    module: &'m mut Module<'a>,
    unit: Unit,
    result: Ty,
    /// Where a list or struct result goes.
    result_block: Option<Value>,
    /// Newest allocation at entry, when this function releases its own.
    mark: Option<Value>,
    /// Lists this function created and never lent out, returnable uncopied.
    fresh: HashSet<String>,
    /// Variables whose address is taken with `&`.
    placed: HashSet<&'a str>,
    /// Lists whose place and length do not change, and these once known.
    steady: HashSet<&'a str>,
    /// Those of them that are only indexed.
    unread: HashSet<&'a str>,
    parts: HashMap<String, (Variable, Variable)>,
    /// Lists of the prelude whose items and length a loop read before it
    /// started, because nothing in the loop can change them (lists.rs).
    headers: HashMap<String, (Variable, Variable)>,
    /// Lists a counted loop pushes to, with their body, items, length and
    /// room in variables; the length goes back to memory when the loop ends
    /// and before any call (lists.rs).
    pushes: HashMap<String, lists::Pushed>,
    /// (continue, break) targets.
    loops: Vec<(Block, Block)>,
    /// While a function's body is placed in its caller: where `return` goes.
    exit: Option<Block>,
    /// For each loop in `loops`, the allocation mark of a turn that gives its
    /// memory back at its end.
    marks: Vec<Option<Value>>,
    /// The function being compiled.
    name: &'a str,
    /// Inlined bodies around the current one, to stop at a few levels.
    depth: usize,
    scopes: Vec<HashMap<String, Local>>,
    functions: HashMap<usize, ir::FuncRef>,
    errors: &'m mut Vec<Diagnostic>,
}

fn flags() -> MemFlagsData {
    MemFlagsData::trusted()
}

/// For several numbers at once, which can start at any number.
fn loose() -> MemFlagsData {
    MemFlagsData::new().with_notrap()
}

impl<'a> Lowering<'_, '_, 'a> {
    fn function(&mut self, function: &'a HirFunction, params: &[Ty], scoped: bool) {
        let entry = self.b.create_block();
        self.b.append_block_params_for_function_params(entry);
        self.b.switch_to_block(entry);
        let mut values = self.b.block_params(entry).to_vec();
        if self.result.is_memory() {
            self.result_block = Some(values.remove(0));
        }
        if scoped {
            let state = self.task_state();
            self.mark = Some(self.b.ins().load(types::I64, flags(), state, 0));
        }
        for (i, (param, (&ty, &v))) in function
            .params
            .iter()
            .zip(params.iter().zip(&values))
            .enumerate()
        {
            if i == 0 && function.is_method() && ty.is_memory() {
                let variable = self.b.declare_var(types::I64);
                self.b.def_var(variable, v);
                let object = Local::Object(variable, ty);
                self.scopes[0].insert(param.name.clone(), object);
                continue;
            }
            if ty == Ty::List && self.unread.contains(param.name.as_str()) {
                self.borrow(&param.name, v);
                continue;
            }
            // A struct the function only reads is read where the caller has
            // it, instead of being copied at every call.
            if matches!(ty, Ty::Struct(_)) && !changes(&function.body, &param.name) {
                let variable = self.b.declare_var(types::I64);
                self.b.def_var(variable, v);
                self.scopes[0].insert(param.name.clone(), Local::Object(variable, ty));
                continue;
            }
            self.declare(&param.name, Val { v, ty });
        }
        if self.unit == Unit::Program && function.name == "main" {
            for global in &self.module.program.globals {
                if let Err(error) = self.start_global(global) {
                    self.errors.push(error);
                }
            }
        }
        self.body(&function.body);
        // Only reached by functions without a result, and by unreachable code.
        self.leave(None);
        let zero =
            (self.result != Ty::Void && !self.result.is_memory()).then(|| self.zero(self.result));
        self.b.ins().return_(zero.as_slice());
    }

    fn start_global(&mut self, global: &'a agilang_ir::HirGlobal) -> Res<()> {
        let (ty, at) = self.module.globals[global.name.as_str()];
        if matches!(global.value, HirExpr::Call { .. }) {
            return Ok(()); // made in `main`; until then it is zero
        }
        let value = self.expr(&global.value)?;
        let v = self.convert(value, ty, global.span)?;
        let address = self.global(at);
        self.store(Val { v, ty }, address, 0);
        Ok(())
    }

    fn fail<T>(&self, message: impl Into<String>, span: Span) -> Res<T> {
        Err(unsupported(message, span))
    }

    // ---- Values and memory. ----

    fn int(&mut self, value: i64) -> Value {
        self.b.ins().iconst(types::I64, value)
    }

    fn zero(&mut self, ty: Ty) -> Value {
        match ty {
            Ty::F64 => self.b.ins().f64const(0.0),
            Ty::F32 => self.b.ins().f32const(0.0),
            _ => self.b.ins().iconst(ty.ir(), 0),
        }
    }

    fn symbol(&mut self, namespace: u32, index: usize) -> Value {
        let name = self
            .b
            .func
            .declare_imported_user_function(UserExternalName::new(namespace, index as u32));
        let global = self.b.create_global_value(GlobalValueData::Symbol {
            name: ExternalName::user(name),
            offset: 0.into(),
            colocated: true,
            tls: false,
        });
        self.b.ins().symbol_value(types::I64, global)
    }

    /// Runtime memory: one block per program, or per task in a kernel.
    fn task_state(&mut self) -> Value {
        match self.module.target.os {
            Os::Kernel => self.runtime("rt_task_state", &[]).v,
            Os::Windows if self.module.threaded => self.runtime("rt_windows_block", &[]).v,
            Os::Linux if self.module.threaded => self.runtime("rt_task_state", &[]).v,
            _ => self.symbol(2, 0),
        }
    }

    fn text(&mut self, text: &str) -> Val {
        let id = self.module.text(text);
        Val {
            v: self.symbol(1, id),
            ty: Ty::Text,
        }
    }

    fn slot(&mut self, size: u32) -> ir::StackSlot {
        self.b.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            size.next_multiple_of(8),
            3,
        ))
    }

    fn temporary(&mut self, size: u32) -> Value {
        let slot = self.slot(size);
        self.b.ins().stack_addr(types::I64, slot, 0)
    }

    fn copy(&mut self, target: Value, source: Value, size: u32) {
        // Load everything first, in case the blocks overlap.
        let mut pieces = vec![];
        let mut at = 0;
        while at < size {
            let ty = match size - at {
                8.. => types::I64,
                4.. => types::I32,
                2.. => types::I16,
                _ => types::I8,
            };
            let v = self.b.ins().load(ty, flags(), source, at as i32);
            pieces.push((v, at as i32));
            at += ty.bytes();
        }
        for (v, at) in pieces {
            self.b.ins().store(flags(), v, target, at);
        }
    }

    fn load(&mut self, ty: Ty, address: Value, offset: i32) -> Val {
        let v = if ty.is_memory() {
            self.b.ins().iadd_imm_s(address, i64::from(offset))
        } else {
            self.b.ins().load(ty.ir(), flags(), address, offset)
        };
        Val { v, ty }
    }

    fn store(&mut self, value: Val, address: Value, offset: i32) {
        if value.ty.is_memory() {
            let target = self.b.ins().iadd_imm_s(address, i64::from(offset));
            let size = self.module.size(value.ty);
            self.copy(target, value.v, size);
        } else {
            self.b.ins().store(flags(), value.v, address, offset);
        }
    }

    /// A list parameter that uses the list of the caller.
    fn borrow(&mut self, name: &str, address: Value) {
        let parts = (
            self.b.declare_var(types::I64),
            self.b.declare_var(types::I64),
        );
        let data = self.load(Ty::I64, address, 0).v;
        let length = self.load(Ty::I64, address, LENGTH).v;
        self.b.def_var(parts.0, data);
        self.b.def_var(parts.1, length);
        self.parts.insert(name.to_string(), parts);
        let variable = self.b.declare_var(types::I64);
        self.b.def_var(variable, address);
        let local = Local::Object(variable, Ty::List);
        let scope = self.scopes.last_mut().unwrap();
        scope.insert(name.to_string(), local);
    }

    /// Calls a function of a C library, which is opened at the first call.
    fn outside_call(
        &mut self,
        function: &agilang_ir::HirExtern,
        args: &'a [HirExpr],
        span: Span,
    ) -> Res<Val> {
        self.needs_system(&function.name, span)?;
        let result = self.module.ty(&function.return_type, span)?;
        let mut signature = Signature::new(match self.module.target.os {
            Os::Windows => CallConv::WindowsFastcall,
            Os::MacOs => CallConv::AppleAarch64,
            _ => CallConv::SystemV,
        });
        let mut values = vec![];
        for (arg, ty) in args.iter().zip(&function.params) {
            let ty = self.module.ty(ty, span)?;
            if ty.is_memory() {
                return self.fail("the native backend gives C numbers and pointers only", span);
            }
            let value = self.expr(arg)?;
            values.push(self.convert(value, ty, span)?);
            signature.params.push(AbiParam::new(ty.ir()));
        }
        if result.is_memory() {
            return self.fail(
                "the native backend gets from C numbers and pointers only",
                span,
            );
        }
        if result != Ty::Void {
            signature.returns.push(AbiParam::new(result.ir()));
        }
        let mut text = |text: &str| {
            let id = self.module.text(text);
            Val {
                v: self.symbol(1, id),
                ty: Ty::Text,
            }
        };
        let (library, name) = (text(&function.library), text(&function.name));
        let address = self.runtime("rt_outside", &[library, name]).v;
        let signature = self.b.import_signature(signature);
        // C code finds its own data only between these two.
        let mine = self.runtime("rt_outside_start", &[]);
        let call = self.b.ins().call_indirect(signature, address, &values);
        let answer = self.b.inst_results(call).first().copied();
        self.runtime("rt_outside_end", &[mine]);
        Ok(Val {
            v: match answer {
                Some(v) => v,
                None => self.int(0),
            },
            ty: result,
        })
    }

    /// The value of a short function, computed here instead of called.
    fn in_place(
        &mut self,
        function: &'a HirFunction,
        value: &'a HirExpr,
        args: &[Val],
        span: Span,
    ) -> Res<Option<Val>> {
        let (types, result) = self.module.signature(function).map(|t| (t.1, t.2))?;
        let numbers = types
            .iter()
            .all(|ty| ty.is_number() || matches!(ty, Ty::Bool | Ty::List | Ty::Pointer));
        if types.len() != args.len() || !numbers || result.is_memory() {
            return Ok(None);
        }
        let mut values = vec![];
        for (arg, &ty) in args.iter().zip(&types) {
            if (arg.ty == Ty::List) != (ty == Ty::List) {
                return Ok(None);
            }
            values.push(Val {
                v: if ty == Ty::List {
                    arg.v
                } else {
                    self.convert(*arg, ty, span)?
                },
                ty,
            });
        }
        // Names of the caller mean nothing in the function.
        let scopes = std::mem::replace(&mut self.scopes, vec![HashMap::new()]);
        let parts = std::mem::take(&mut self.parts);
        let headers = std::mem::take(&mut self.headers);
        let pushes = std::mem::take(&mut self.pushes);
        let placed = std::mem::take(&mut self.placed);
        let steady = std::mem::take(&mut self.steady);
        for (param, value) in function.params.iter().zip(values) {
            if value.ty == Ty::List {
                self.borrow(&param.name, value.v);
            } else {
                self.declare(&param.name, value);
            }
        }
        let answer = self.expr(value).and_then(|v| {
            if result == Ty::Void {
                Ok((v.ty, self.int(0)))
            } else {
                Ok((v.ty, self.convert(v, result, span)?))
            }
        });
        self.scopes = scopes;
        self.parts = parts;
        self.headers = headers;
        self.pushes = pushes;
        self.placed = placed;
        self.steady = steady;
        Ok(Some(Val {
            v: answer?.1,
            ty: result,
        }))
    }

    /// The body of a small leaf function (vector::small_leaf), placed in the
    /// caller: no call, and the caller's optimizer sees through it.
    fn inline_body(
        &mut self,
        function: &'a HirFunction,
        args: &[Val],
        span: Span,
    ) -> Res<Option<Val>> {
        let (types, result) = self.module.signature(function).map(|t| (t.1, t.2))?;
        let plain = |ty: &Ty| ty.is_number() || matches!(ty, Ty::Bool | Ty::Pointer);
        if types.len() != args.len()
            || !types.iter().all(plain)
            || !(plain(&result) || result == Ty::Void)
        {
            return Ok(None);
        }
        if args.iter().any(|a| a.ty == Ty::List) {
            return Ok(None);
        }
        let mut values = vec![];
        for (arg, &ty) in args.iter().zip(&types) {
            values.push(Val {
                v: self.convert(*arg, ty, span)?,
                ty,
            });
        }
        let exit = self.b.create_block();
        if result != Ty::Void {
            self.b.append_block_param(exit, result.ir());
        }
        let scopes = std::mem::replace(&mut self.scopes, vec![HashMap::new()]);
        let parts = std::mem::take(&mut self.parts);
        let headers = std::mem::take(&mut self.headers);
        let pushes = std::mem::take(&mut self.pushes);
        let placed = std::mem::replace(&mut self.placed, placed(&function.body));
        let steady = std::mem::take(&mut self.steady);
        let unread = std::mem::take(&mut self.unread);
        let fresh = std::mem::take(&mut self.fresh);
        let loops = std::mem::take(&mut self.loops);
        let marks = std::mem::take(&mut self.marks);
        let outer_exit = self.exit.replace(exit);
        let outer_result = std::mem::replace(&mut self.result, result);
        let mark = self.mark.take();
        let result_block = self.result_block.take();
        self.depth += 1;
        for (param, value) in function.params.iter().zip(values) {
            self.declare(&param.name, value);
        }
        self.body(&function.body);
        // Falling off the end returns nothing, or zero.
        let out: Vec<ir::BlockArg> = if result == Ty::Void {
            vec![]
        } else {
            vec![ir::BlockArg::Value(self.zero(result))]
        };
        self.b.ins().jump(exit, &out);
        self.depth -= 1;
        self.scopes = scopes;
        self.parts = parts;
        self.headers = headers;
        self.pushes = pushes;
        self.placed = placed;
        self.steady = steady;
        self.unread = unread;
        self.fresh = fresh;
        self.loops = loops;
        self.marks = marks;
        self.exit = outer_exit;
        self.result = outer_result;
        self.mark = mark;
        self.result_block = result_block;
        self.b.switch_to_block(exit);
        let v = if result == Ty::Void {
            self.int(0)
        } else {
            self.b.block_params(exit)[0]
        };
        Ok(Some(Val { v, ty: result }))
    }

    /// At the start of a loop turn: the allocation mark, when the turn's
    /// memory can be given back at its end (lower/release.rs).
    fn turn_mark(&mut self, body: &'a [HirStmt], own: &[&'a str]) -> Option<Value> {
        if self.unit != Unit::Program
            || self.module.target.os == Os::Kernel
            || self.exit.is_some()
            || !self.body_allocates(body)
            || !release::releasable(
                self.module.program,
                &self.module.global_users,
                &self.module.quiet,
                self.name,
                body,
                own,
            )
        {
            return None;
        }
        let state = self.task_state();
        Some(self.b.ins().load(types::I64, flags(), state, 0))
    }

    /// Gives back the memory of the current turn of the innermost loop.
    fn release_turn(&mut self) {
        if let Some(Some(mark)) = self.marks.last().copied() {
            let word = |v| Val { v, ty: Ty::I64 };
            let none = self.int(0);
            self.runtime("rt_leave", &[word(mark), word(none)]);
        }
    }

    /// Whether the statements may make memory that a turn would hold.
    fn body_allocates(&self, body: &'a [HirStmt]) -> bool {
        let mut allocates = false;
        walk(body, &mut |e| match e {
            HirExpr::ListLiteral(..) => allocates = true,
            HirExpr::ObjectLiteral(_, ty, _) if !matches!(ty, Type::Struct(_)) => allocates = true,
            HirExpr::Binary {
                op: HirBinaryOp::Add,
                left,
                ..
            } if *left.ty() == Type::String => allocates = true,
            HirExpr::Call { callee, .. } => {
                let name = callee_name(callee);
                allocates |= if find(self.module.program, name).is_some() {
                    self.module
                        .allocating
                        .contains(&(Unit::Program, name.to_string()))
                } else {
                    !never_allocates(name)
                };
            }
            _ => {}
        });
        allocates
    }

    fn declare(&mut self, name: &str, value: Val) {
        let local = if value.ty.is_memory() {
            let slot = self.slot(self.module.size(value.ty));
            let address = self.b.ins().stack_addr(types::I64, slot, 0);
            self.store(value, address, 0);
            if value.ty == Ty::List && self.steady.contains(name) {
                let parts = (
                    self.b.declare_var(types::I64),
                    self.b.declare_var(types::I64),
                );
                let data = self.load(Ty::I64, address, 0).v;
                let length = self.load(Ty::I64, address, LENGTH).v;
                self.b.def_var(parts.0, data);
                self.b.def_var(parts.1, length);
                self.parts.insert(name.to_string(), parts);
            }
            Local::Memory(slot, value.ty)
        } else if self.placed.contains(name) {
            let slot = self.slot(8);
            let address = self.b.ins().stack_addr(types::I64, slot, 0);
            self.store(value, address, 0);
            Local::Placed(slot, value.ty)
        } else {
            let variable = self.b.declare_var(value.ty.ir());
            self.b.def_var(variable, value.v);
            Local::Scalar(variable, value.ty)
        };
        self.scopes
            .last_mut()
            .unwrap()
            .insert(name.to_string(), local);
    }

    fn local(&self, name: &str) -> Option<Local> {
        let local = self.scopes.iter().rev().find_map(|s| s.get(name)).copied();
        let global = || {
            self.module
                .globals
                .get(name)
                .filter(|_| self.unit == Unit::Program)
        };
        local.or_else(|| global().map(|&(ty, at)| Local::Global(at, ty)))
    }

    fn global(&mut self, at: u32) -> Value {
        let state = self.symbol(2, 0);
        self.b.ins().iadd_imm_s(state, i64::from(at))
    }

    /// Numeric conversions as in C, except that a decimal outside the integer
    /// range saturates instead of being undefined.
    fn convert(&mut self, value: Val, to: Ty, span: Span) -> Res<Value> {
        let (v, from) = (value.v, value.ty);
        if from == to || matches!((from, to), (Ty::Text, Ty::Pointer)) {
            return Ok(v);
        }
        if let (Ty::Enum(_), Ty::I32) = (from, to) {
            return Ok(v);
        }
        if !from.is_number() || !to.is_number() {
            return self.fail(
                format!("the native backend cannot use {from:?} where {to:?} is needed"),
                span,
            );
        }
        // The processors convert between decimals and 32 or 64 bits only.
        let through = match (from.is_float(), to.is_float()) {
            (true, false) if to.is_small() => Some(Ty::I64),
            (false, true) if from.is_small() => Some(Ty::I32),
            _ => None,
        };
        if let Some(middle) = through {
            let v = self.convert(value, middle, span)?;
            return self.convert(Val { v, ty: middle }, to, span);
        }
        let ir = to.ir();
        let ins = self.b.ins();
        Ok(match (from.is_float(), to.is_float()) {
            (true, true) if to == Ty::F64 => ins.fpromote(ir, v),
            (true, true) => ins.fdemote(ir, v),
            (false, true) if from == Ty::Bool => {
                let wide = ins.uextend(types::I32, v);
                self.b.ins().fcvt_from_uint(ir, wide)
            }
            (false, true) if from.is_unsigned() => ins.fcvt_from_uint(ir, v),
            (false, true) => ins.fcvt_from_sint(ir, v),
            (_, false) if to == Ty::Bool => self.truth(value),
            (true, false) if to.is_unsigned() => ins.fcvt_to_uint_sat(ir, v),
            (true, false) => ins.fcvt_to_sint_sat(ir, v),
            (false, false) => {
                let (a, b) = (from.ir().bits(), ir.bits());
                if a > b {
                    ins.ireduce(ir, v)
                } else if a == b {
                    v
                } else if from.is_unsigned() {
                    ins.uextend(ir, v)
                } else {
                    ins.sextend(ir, v)
                }
            }
        })
    }

    /// Address of something with a place in memory.
    fn place(&mut self, expr: &'a HirExpr) -> Res<Value> {
        let span = expr.span();
        match expr {
            HirExpr::Identifier(name, _, _) => match self.local(name) {
                Some(Local::Memory(slot, _) | Local::Placed(slot, _)) => {
                    Ok(self.b.ins().stack_addr(types::I64, slot, 0))
                }
                Some(Local::Object(variable, _)) => Ok(self.b.use_var(variable)),
                Some(Local::Global(at, _)) => Ok(self.global(at)),
                _ => self.fail(format!("`{name}` has no address"), span),
            },
            HirExpr::MemberAccess { object, member, .. } => {
                let object = self.expr(object)?;
                let (_, offset) = self.field(object, member, span)?;
                Ok(self.b.ins().iadd_imm_s(object.v, i64::from(offset)))
            }
            HirExpr::Index {
                object, index, ty, ..
            } => {
                let base = self.expr(object)?.v;
                let index = self.index(index)?;
                let ty = self.module.ty(ty, span)?;
                let size = self.module.layout(ty).0;
                let offset = self.b.ins().imul_imm_s(index, i64::from(size));
                Ok(self.b.ins().iadd(base, offset))
            }
            _ => self.fail("this value has no address", span),
        }
    }

    fn pointer_arithmetic(
        &mut self,
        ty: &Type,
        a: Val,
        op: HirBinaryOp,
        b: Val,
        span: Span,
    ) -> Res<Val> {
        use HirBinaryOp as Op;
        let compare = match op {
            Op::Equal => Some(IntCC::Equal),
            Op::NotEqual => Some(IntCC::NotEqual),
            Op::Less => Some(IntCC::UnsignedLessThan),
            Op::LessEqual => Some(IntCC::UnsignedLessThanOrEqual),
            Op::Greater => Some(IntCC::UnsignedGreaterThan),
            Op::GreaterEqual => Some(IntCC::UnsignedGreaterThanOrEqual),
            _ => None,
        };
        if let (Some(compare), Ty::Pointer) = (compare, b.ty) {
            return Ok(Val {
                v: self.b.ins().icmp(compare, a.v, b.v),
                ty: Ty::Bool,
            });
        }
        let Type::Pointer(inner) = ty else {
            return self.fail("this operator does not work on functions", span);
        };
        let inner = self.module.ty(inner, span)?;
        let size = i64::from(self.module.layout(inner).0);
        if b.ty == Ty::Pointer {
            let bytes = self.b.ins().isub(a.v, b.v);
            let size = self.int(size);
            return Ok(Val {
                v: self.b.ins().sdiv(bytes, size),
                ty: Ty::I64,
            });
        }
        let count = self.convert(b, Ty::I64, span)?;
        let bytes = self.b.ins().imul_imm_s(count, size);
        let v = match op {
            Op::Add => self.b.ins().iadd(a.v, bytes),
            Op::Subtract => self.b.ins().isub(a.v, bytes),
            _ => return self.fail("this operator does not work on pointers", span),
        };
        Ok(Val { v, ty: Ty::Pointer })
    }

    /// Operations that the compiler adds for pointers and function values.
    fn special(&mut self, name: &str, args: &'a [HirExpr], result: &Type, span: Span) -> Res<Val> {
        let pointer = |v| Val { v, ty: Ty::Pointer };
        let word = |v| Val { v, ty: Ty::I64 };
        match name {
            "@zero" => {
                let ty = self.module.ty(result, span)?;
                if ty == Ty::Text {
                    return Ok(self.text(""));
                }
                if !ty.is_memory() {
                    let v = self.zero(ty);
                    return Ok(Val { v, ty });
                }
                let size = self.module.size(ty);
                let v = self.temporary(size);
                let zero = self.int(0);
                for at in 0..size.div_ceil(8) as i32 {
                    self.b.ins().store(flags(), zero, v, at * 8);
                }
                return Ok(Val { v, ty });
            }
            "@error_kind" => return Ok(self.runtime("rt_error_kind", &[])),
            "@error_message" => return Ok(self.runtime("rt_error_message", &[])),
            _ => {}
        }
        match (name, &args[0]) {
            ("@function", HirExpr::Identifier(function, _, _)) => {
                let code = self.code_of(function, span)?;
                if self.module.target.os == Os::Kernel {
                    return self.fail(
                        "a kernel cannot use functions as values yet; use hw_fn_addr",
                        span,
                    );
                }
                let id = self.module.ids[&(self.unit, function.clone())];
                let next = self.module.state_size;
                let at = *self.module.cells.entry(id).or_insert(next);
                self.module.state_size = next.max(at + 8);
                let cell = self.global(at);
                self.b.ins().store(flags(), code, cell, 0);
                Ok(pointer(cell))
            }
            ("@closure", HirExpr::Identifier(function, _, _)) => {
                let code = self.code_of(function, span)?;
                let boxes = self.args(&args[1..])?;
                let size = self.int(args.len() as i64 * 8);
                let block = self.runtime("scoped", &[word(size)]).v;
                self.b.ins().store(flags(), code, block, 0);
                for (i, part) in boxes.iter().enumerate() {
                    self.b.ins().store(flags(), part.v, block, i as i32 * 8 + 8);
                }
                Ok(pointer(block))
            }
            ("@box", value) => {
                let Type::Pointer(inner) = result else {
                    return self.fail("a box needs a type", span);
                };
                let value = self.expr(value)?;
                let ty = self.module.ty(inner, span)?;
                let v = self.convert(value, ty, span)?;
                let size = self.int(i64::from(self.module.layout(ty).0));
                let block = self.runtime("scoped", &[word(size)]).v;
                self.store(Val { v, ty }, block, 0);
                Ok(pointer(block))
            }
            ("@array", _) => {
                let Type::Pointer(inner) = result else {
                    return self.fail("these values need a type", span);
                };
                let ty = self.module.ty(inner, span)?;
                let size = self.module.layout(ty).0;
                let block = self.temporary(size * args.len() as u32);
                for (i, value) in args.iter().enumerate() {
                    let value = self.expr(value)?;
                    let v = self.convert(value, ty, span)?;
                    self.store(Val { v, ty }, block, (i as u32 * size) as i32);
                }
                Ok(pointer(block))
            }
            ("@if", condition) => {
                let ty = self.module.ty(result, span)?;
                let memory = ty.is_memory();
                let slot = match memory {
                    true => self.temporary(self.module.size(ty)),
                    false => self.temporary(8),
                };
                let [yes, no, done] = [0; 3].map(|_| self.b.create_block());
                self.branch(condition, yes, no)?;
                for (block, value) in [(yes, &args[1]), (no, &args[2])] {
                    self.b.switch_to_block(block);
                    let value = self.expr(value)?;
                    let v = self.convert(value, ty, span)?;
                    self.store(Val { v, ty }, slot, 0);
                    self.b.ins().jump(done, &[]);
                }
                self.b.switch_to_block(done);
                Ok(self.load(ty, slot, 0))
            }
            ("@own", size) => {
                let size = self.expr(size)?;
                let block = self.runtime("rt_own", &[size]).v;
                Ok(pointer(block))
            }
            ("@try", function) => {
                self.needs_system(name, span)?;
                let function = self.expr(function)?;
                Ok(self.runtime("rt_try", &[word(function.v)]))
            }
            ("@throw", _) => {
                self.needs_system(name, span)?;
                let parts = self.args(args)?;
                self.runtime("rt_throw", &parts);
                self.b.ins().trap(TrapCode::unwrap_user(1));
                self.after_jump();
                Ok(word(self.int(0)))
            }
            ("@address", place) => Ok(pointer(self.place(place)?)),
            ("@size", sample) => {
                let ty = self.module.ty(sample.ty(), span)?;
                let size = self.module.layout(ty).0;
                Ok(Val {
                    v: self.int(i64::from(size)),
                    ty: Ty::I64,
                })
            }
            ("@list_data", list) => {
                let list = self.expr(list)?;
                Ok(pointer(self.load(Ty::I64, list.v, 0).v))
            }
            ("@ptr", value) => {
                let value = self.expr(value)?;
                let v = match value.ty {
                    Ty::Text | Ty::Pointer => value.v,
                    _ => self.convert(value, Ty::I64, span)?,
                };
                let ty = self.module.ty(result, span)?;
                Ok(Val { v, ty })
            }
            ("@call", function) => {
                let Type::Function(ft) = function.ty() else {
                    return self.fail("this value is not a function", span);
                };
                let block = self.expr(function)?.v;
                let mut values = self.args(&args[1..])?;
                let good = self.b.ins().icmp_imm_s(IntCC::NotEqual, block, 0);
                self.check(good, "rt_null_error", &[]);
                let address = self.b.ins().load(types::I64, flags(), block, 0);
                values.push(pointer(block));
                let env = Type::Pointer(Box::new(Type::Unknown));
                let params = ft.params.iter().chain([&env]);
                let types = self.module.signature_of(params, &ft.ret, span)?;
                self.invoke(types, &values, span, |b, signature, values| {
                    let signature = b.import_signature(signature);
                    b.ins().call_indirect(signature, address, values)
                })
            }
            _ => self.fail(format!("unknown operation `{name}`"), span),
        }
    }

    /// Address of the machine code of a function.
    fn code_of(&mut self, function: &str, span: Span) -> Res<Value> {
        match self.module.function(self.unit, function) {
            Some(id) => Ok(self.symbol(0, id)),
            None => self.fail(format!("unknown function `{function}`"), span),
        }
    }

    fn needs_system(&self, name: &str, span: Span) -> Res<()> {
        if matches!(self.module.target.os, Os::Linux | Os::Windows | Os::MacOs) {
            return Ok(());
        }
        let name = name.trim_start_matches('@');
        self.fail(format!("`{name}` needs Linux or Windows"), span)
    }

    /// Runs `body` with offsets 0, step, 2 * step .. below `end`, which is a
    /// multiple of step. It gets and returns the values that change.
    fn counted(
        &mut self,
        start: Value,
        end: Value,
        step: i64,
        carried: Vec<Value>,
        body: impl Fn(&mut Self, Value, &[Value]) -> Vec<Value>,
    ) -> Vec<Value> {
        let (head, inside, after) = (
            self.b.create_block(),
            self.b.create_block(),
            self.b.create_block(),
        );
        self.b.append_block_param(head, types::I64);
        for value in &carried {
            let ty = self.b.func.dfg.value_type(*value);
            self.b.append_block_param(head, ty);
        }
        let args: Vec<ir::BlockArg> = [start]
            .iter()
            .chain(&carried)
            .map(|v| (*v).into())
            .collect();
        self.b.ins().jump(head, &args);
        self.b.switch_to_block(head);
        let params = self.b.block_params(head).to_vec();
        let more = self.b.ins().icmp(IntCC::SignedLessThan, params[0], end);
        self.b.ins().brif(more, inside, &[], after, &[]);
        self.b.switch_to_block(inside);
        self.b.seal_block(inside);
        let next = body(self, params[0], &params[1..]);
        let at = self.b.ins().iadd_imm_s(params[0], step);
        let args: Vec<ir::BlockArg> = [at].iter().chain(&next).map(|v| (*v).into()).collect();
        self.b.ins().jump(head, &args);
        self.b.seal_block(head);
        self.b.switch_to_block(after);
        self.b.seal_block(after);
        params[1..].to_vec()
    }

    /// Sum of x[i] * y[i]. Four registers add separately; vec_.h of the C
    /// backend adds in the same order, so both give the same bits.
    fn vector_dot(&mut self, x: Value, y: Value, count: Value, single: bool) -> Value {
        let (scalar, vector, shift) = if single {
            (types::F32, types::F32X4, 2)
        } else {
            (types::F64, types::F64X2, 3)
        };
        let bytes = self.b.ins().ishl_imm_u(count, shift);
        let whole = self.b.ins().band_imm_s(bytes, !63);
        let zero = if single {
            self.b.ins().f32const(0.0)
        } else {
            self.b.ins().f64const(0.0)
        };
        let none = self.b.ins().splat(vector, zero);
        let start = self.int(0);
        let sums = self.counted(start, whole, 64, vec![none; 4], |this, at, sums| {
            let (x, y) = (this.b.ins().iadd(x, at), this.b.ins().iadd(y, at));
            (0..4)
                .map(|i| {
                    let place = 16 * i as i32;
                    let a = this.b.ins().load(vector, loose(), x, place);
                    let b = this.b.ins().load(vector, loose(), y, place);
                    let product = this.b.ins().fmul(a, b);
                    this.b.ins().fadd(sums[i], product)
                })
                .collect()
        });
        let left = self.b.ins().fadd(sums[0], sums[1]);
        let right = self.b.ins().fadd(sums[2], sums[3]);
        let all = self.b.ins().fadd(left, right);
        let mut sum = self.b.ins().extractlane(all, 0);
        for lane in 1..if single { 4 } else { 2 } {
            let more = self.b.ins().extractlane(all, lane);
            sum = self.b.ins().fadd(sum, more);
        }
        let step = 1 << shift;
        let sum = self.counted(whole, bytes, step, vec![sum], |this, at, sum| {
            let (x, y) = (this.b.ins().iadd(x, at), this.b.ins().iadd(y, at));
            let a = this.b.ins().load(scalar, loose(), x, 0);
            let b = this.b.ins().load(scalar, loose(), y, 0);
            let product = this.b.ins().fmul(a, b);
            vec![this.b.ins().fadd(sum[0], product)]
        })[0];
        if single {
            self.b.ins().fpromote(types::F64, sum)
        } else {
            sum
        }
    }

    /// y[i] += f[0] * x[i] + .. for `rows` (1 or 4) rows of x that lie `step`
    /// numbers apart, one row after the other for every number.
    fn vector_add(&mut self, values: [Value; 6], single: bool) {
        self.vector_add_rows(values, single, None)
    }

    /// As vector_add; with `known` the row count is fixed when compiling, and
    /// only that loop is generated.
    fn vector_add_rows(
        &mut self,
        [y, x, step, factors, rows, count]: [Value; 6],
        single: bool,
        known: Option<usize>,
    ) {
        let (scalar, vector, shift) = if single {
            (types::F32, types::F32X4, 2)
        } else {
            (types::F64, types::F64X2, 3)
        };
        let bytes = self.b.ins().ishl_imm_u(count, shift);
        let whole = self.b.ins().band_imm_s(bytes, !31);
        let width = self.b.ins().ishl_imm_u(step, shift);
        let (four, one, after) = (
            self.b.create_block(),
            self.b.create_block(),
            self.b.create_block(),
        );
        let cases: Vec<(Block, usize)> = match known {
            Some(4) => {
                self.b.ins().jump(four, &[]);
                vec![(four, 4)]
            }
            Some(_) => {
                self.b.ins().jump(one, &[]);
                vec![(one, 1)]
            }
            None => {
                let many = self.b.ins().icmp_imm_s(IntCC::Equal, rows, 4);
                self.b.ins().brif(many, four, &[], one, &[]);
                vec![(four, 4), (one, 1)]
            }
        };
        for (block, rows) in cases {
            self.b.switch_to_block(block);
            self.b.seal_block(block);
            let mut lines = vec![x];
            let mut single_factors = vec![];
            let mut wide_factors = vec![];
            for row in 0..rows {
                if row > 0 {
                    let line = self.b.ins().iadd(lines[row - 1], width);
                    lines.push(line);
                }
                let place = (row << shift) as i32;
                let factor = self.b.ins().load(scalar, loose(), factors, place);
                single_factors.push(factor);
                wide_factors.push(self.b.ins().splat(vector, factor));
            }
            let start = self.int(0);
            let run =
                |this: &mut Self, from, to, step, ty: ir::Type, factors: &[Value], parts: i32| {
                    this.counted(from, to, step, vec![], |this, at, _| {
                        let target = this.b.ins().iadd(y, at);
                        let sources: Vec<Value> =
                            lines.iter().map(|&l| this.b.ins().iadd(l, at)).collect();
                        for part in 0..parts {
                            let place = 16 * part;
                            let mut sum = this.b.ins().load(ty, loose(), target, place);
                            for (source, factor) in sources.iter().zip(factors) {
                                let a = this.b.ins().load(ty, loose(), *source, place);
                                let product = this.b.ins().fmul(*factor, a);
                                sum = this.b.ins().fadd(sum, product);
                            }
                            this.b.ins().store(loose(), sum, target, place);
                        }
                        vec![]
                    });
                };
            run(self, start, whole, 32, vector, &wide_factors, 2);
            run(self, whole, bytes, 1 << shift, scalar, &single_factors, 1);
            self.b.ins().jump(after, &[]);
        }
        self.b.switch_to_block(after);
        self.b.seal_block(after);
    }

    /// vec_dot and vec_add (with 1 or 4 rows written in the program) as code
    /// in the caller instead of a call. Other row counts go to the runtime,
    /// which refuses them.
    fn vector_in_place(&mut self, name: &str, args: &'a [HirExpr]) -> Res<Option<Val>> {
        match name {
            "vec_dot" | "vec_dot32" => {
                let values = self.args(args)?;
                let single = name == "vec_dot32";
                Ok(Some(Val {
                    v: self.vector_dot(values[0].v, values[1].v, values[2].v, single),
                    ty: Ty::F64,
                }))
            }
            "vec_add" | "vec_axpy" | "vec_add32" => {
                let rows = match args.get(4) {
                    Some(HirExpr::Integer(1, ..)) => 1,
                    Some(HirExpr::Integer(4, ..)) => 4,
                    _ => return Ok(None),
                };
                let values = self.args(args)?;
                let single = name == "vec_add32";
                let mut words = [values[0].v; 6];
                for (i, value) in values.iter().enumerate().take(6) {
                    words[i] = if value.ty == Ty::I32 {
                        self.b.ins().sextend(types::I64, value.v)
                    } else {
                        value.v
                    };
                }
                self.vector_add_rows(words, single, Some(rows));
                Ok(Some(Val {
                    v: self.int(0),
                    ty: Ty::Void,
                }))
            }
            _ => Ok(None),
        }
    }

    /// 1 if the number is not zero.
    fn truth(&mut self, value: Val) -> Value {
        if value.ty.is_float() {
            let zero = self.zero(value.ty);
            self.b.ins().fcmp(FloatCC::NotEqual, value.v, zero)
        } else if value.ty == Ty::Bool {
            value.v
        } else {
            self.b.ins().icmp_imm_s(IntCC::NotEqual, value.v, 0)
        }
    }

    // ---- Calls. ----

    fn call(&mut self, unit: Unit, name: &str, args: &[Val], span: Span) -> Res<Val> {
        let Some(id) = self.module.function(unit, name) else {
            return self.fail(
                format!("the native backend does not support `{name}` yet"),
                span,
            );
        };
        let declaration = find(self.module.unit(unit), name).unwrap();
        let types = self.module.signature(declaration)?;
        if types.1.len() != args.len() {
            return self.fail(
                format!(
                    "`{name}` takes {} arguments, not {}",
                    types.1.len(),
                    args.len()
                ),
                span,
            );
        }
        let known = self.functions.get(&id).copied();
        let mut used = None;
        let value = self.invoke(types, args, span, |b, signature, values| {
            let function = known.unwrap_or_else(|| {
                let signature = b.import_signature(signature);
                let name = b
                    .func
                    .declare_imported_user_function(UserExternalName::new(0, id as u32));
                b.import_function(ExtFuncData {
                    name: ExternalName::user(name),
                    signature,
                    colocated: true,
                    patchable: false,
                })
            });
            used = Some(function);
            b.ins().call(function, values)
        })?;
        if let Some(function) = used {
            self.functions.insert(id, function);
        }
        Ok(value)
    }

    /// Passes the arguments, makes the call and collects the result.
    fn invoke(
        &mut self,
        (signature, params, result): (Signature, Vec<Ty>, Ty),
        args: &[Val],
        span: Span,
        call: impl FnOnce(&mut FunctionBuilder, Signature, &[Value]) -> ir::Inst,
    ) -> Res<Val> {
        let mut values = vec![];
        let mut result_block = None;
        if result.is_memory() {
            let size = self.module.size(result);
            let block = self.temporary(size);
            result_block = Some(block);
            values.push(block);
        }
        for (&arg, &ty) in args.iter().zip(&params) {
            values.push(self.convert(arg, ty, span)?);
        }
        let call = call(&mut self.b, signature, &values);
        let v = match result_block {
            Some(block) => block,
            None if result == Ty::Void => self.int(0),
            None => self.b.inst_results(call)[0],
        };
        Ok(Val { v, ty: result })
    }

    fn runtime(&mut self, name: &str, args: &[Val]) -> Val {
        self.call(Unit::Runtime, name, args, Span::default())
            .unwrap_or_else(|e| panic!("runtime.agi: {name}: {}", e.message))
    }

    /// Stops the program with a message unless `good` is 1.
    fn check(&mut self, good: Value, failure: &str, args: &[Val]) {
        let bad = self.b.create_block();
        let next = self.b.create_block();
        self.b.set_cold_block(bad);
        self.b.ins().brif(good, next, &[], bad, &[]);
        self.b.switch_to_block(bad);
        self.runtime(failure, args);
        self.b.ins().trap(TrapCode::unwrap_user(1));
        self.b.switch_to_block(next);
    }

    /// Releases this function's text and lists, except the returned one.
    fn leave(&mut self, keep: Option<Value>) {
        if let Some(mark) = self.mark {
            let keep = match keep {
                Some(v) => v,
                None => self.int(0),
            };
            // Most returns have nothing to give back: nothing was made since
            // the mark (the memory was only for failures), or only the value
            // returned. Those are checked here instead of in a call.
            let state = self.task_state();
            let newest = self.b.ins().load(types::I64, flags(), state, 0);
            let none = self.b.ins().icmp(IntCC::Equal, newest, mark);
            let kept = self.b.ins().icmp(IntCC::Equal, newest, keep);
            let slow = self.b.create_block();
            let check_kept = self.b.create_block();
            let only = self.b.create_block();
            let done = self.b.create_block();
            self.b.set_cold_block(slow);
            self.b.ins().brif(none, done, &[], check_kept, &[]);
            self.b.switch_to_block(check_kept);
            self.b.ins().brif(kept, only, &[], slow, &[]);
            self.b.switch_to_block(only);
            let older = self.b.ins().load(types::I64, flags(), newest, -16);
            let alone = self.b.ins().icmp(IntCC::Equal, older, mark);
            self.b.ins().brif(alone, done, &[], slow, &[]);
            self.b.switch_to_block(slow);
            let word = |v| Val { v, ty: Ty::I64 };
            self.runtime("rt_leave", &[word(mark), word(keep)]);
            self.b.ins().jump(done, &[]);
            self.b.switch_to_block(done);
        }
    }

    // ---- Statements. ----

    fn body(&mut self, stmts: &'a [HirStmt]) {
        self.scopes.push(HashMap::new());
        for stmt in stmts {
            if let Err(error) = self.stmt(stmt) {
                self.errors.push(error);
                // Declare the name anyway, to avoid follow-on errors.
                if let HirStmt::Let { name, ty, span, .. } = stmt {
                    if let Ok(ty) = self.module.ty(ty, *span) {
                        let v = match ty.is_memory() {
                            true => self.temporary(self.module.size(ty)),
                            false => self.zero(ty),
                        };
                        self.declare(name, Val { v, ty });
                    }
                }
            }
        }
        self.scopes.pop();
    }

    /// Code after a jump is unreachable but still needs a block to live in.
    fn after_jump(&mut self) {
        let block = self.b.create_block();
        self.b.switch_to_block(block);
    }

    fn branch(&mut self, condition: &'a HirExpr, yes: Block, no: Block) -> Res<()> {
        // Jump straight to the targets instead of materializing booleans.
        if let HirExpr::Binary {
            left, op, right, ..
        } = condition
        {
            let middle = match op {
                HirBinaryOp::And => {
                    let middle = self.b.create_block();
                    self.branch(left, middle, no)?;
                    Some(middle)
                }
                HirBinaryOp::Or => {
                    let middle = self.b.create_block();
                    self.branch(left, yes, middle)?;
                    Some(middle)
                }
                _ => None,
            };
            if let Some(middle) = middle {
                self.b.switch_to_block(middle);
                return self.branch(right, yes, no);
            }
        }
        let value = self.expr(condition)?;
        let truth = self.convert(value, Ty::Bool, condition.span())?;
        self.b.ins().brif(truth, yes, &[], no, &[]);
        Ok(())
    }

    fn stmt(&mut self, stmt: &'a HirStmt) -> Res<()> {
        match stmt {
            HirStmt::Let {
                name,
                ty,
                value,
                span,
                ..
            } => {
                let v = self.expr(value)?;
                let v = match ty {
                    Type::Unknown => v,
                    _ => {
                        let ty = self.module.ty(ty, *span)?;
                        Val {
                            v: self.convert(v, ty, *span)?,
                            ty,
                        }
                    }
                };
                if v.ty == Ty::Void {
                    return self.fail("this call returns nothing to store", *span);
                }
                self.declare(name, v);
            }
            HirStmt::Assign {
                target,
                value,
                span,
            } => self.assign(target, value, *span)?,
            HirStmt::Return { value, span } => {
                self.return_value(value.as_ref(), *span)?;
                self.after_jump();
            }
            HirStmt::Break { span } | HirStmt::Continue { span } => {
                let Some(&(again, out)) = self.loops.last() else {
                    return self.fail("this only works inside a loop", *span);
                };
                let target = match stmt {
                    HirStmt::Break { .. } => out,
                    _ => again,
                };
                self.release_turn();
                self.b.ins().jump(target, &[]);
                self.after_jump();
            }
            HirStmt::If {
                condition,
                then_body,
                else_body,
                ..
            } => {
                let yes = self.b.create_block();
                let no = self.b.create_block();
                let end = self.b.create_block();
                self.branch(condition, yes, no)?;
                self.b.switch_to_block(yes);
                self.body(then_body);
                self.b.ins().jump(end, &[]);
                self.b.switch_to_block(no);
                self.body(else_body);
                self.b.ins().jump(end, &[]);
                self.b.switch_to_block(end);
            }
            HirStmt::Match { subject, arms, .. } => self.match_arms(subject, arms)?,
            HirStmt::While {
                condition, body, ..
            } => {
                let head = self.b.create_block();
                let inside = self.b.create_block();
                let out = self.b.create_block();
                let outer_headers = self.hoist_headers(condition, body);
                let pushed = self.prepare_pushes(condition, body)?;
                self.copy_loop(condition, body)?;
                self.search_loop(condition, body)?;
                if !self.simd_loop(condition, body)? {
                    self.vector_loop(condition, body)?;
                }
                // A cheap condition stands at both ends, which saves a jump
                // in every round.
                let twice = vector::is_simple(condition);
                if twice {
                    self.branch(condition, inside, out)?;
                } else {
                    self.b.ins().jump(head, &[]);
                    self.b.switch_to_block(head);
                    self.branch(condition, inside, out)?;
                }
                self.b.switch_to_block(inside);
                self.loops.push((head, out));
                let mark = self.turn_mark(body, &[]);
                self.marks.push(mark);
                self.body(body);
                self.release_turn();
                self.marks.pop();
                self.loops.pop();
                self.b.ins().jump(head, &[]);
                if twice {
                    self.b.switch_to_block(head);
                    self.branch(condition, inside, out)?;
                }
                self.b.switch_to_block(out);
                self.finish_pushes(&pushed);
                self.headers = outer_headers;
            }
            HirStmt::ForIn {
                key_name,
                value_name,
                iterable,
                body,
                span,
            } => self.for_in(key_name, value_name.as_deref(), iterable, body, *span)?,
            HirStmt::Expr(expr) => {
                self.expr(expr)?;
            }
        }
        Ok(())
    }

    fn assign(&mut self, target: &'a HirExpr, value: &'a HirExpr, span: Span) -> Res<()> {
        match target {
            HirExpr::Identifier(name, _, _) => {
                let v = self.expr(value)?;
                match self.local(name) {
                    Some(Local::Scalar(variable, ty)) => {
                        let v = self.convert(v, ty, span)?;
                        self.b.def_var(variable, v);
                    }
                    Some(Local::Memory(slot, ty) | Local::Placed(slot, ty)) => {
                        let v = self.convert(v, ty, span)?;
                        let address = self.b.ins().stack_addr(types::I64, slot, 0);
                        self.store(Val { v, ty }, address, 0);
                    }
                    Some(Local::Object(variable, ty)) => {
                        let v = self.convert(v, ty, span)?;
                        let address = self.b.use_var(variable);
                        self.store(Val { v, ty }, address, 0);
                    }
                    Some(Local::Global(at, ty)) => {
                        let v = self.convert(v, ty, span)?;
                        let address = self.global(at);
                        self.store(Val { v, ty }, address, 0);
                    }
                    None => return self.fail(format!("unknown variable `{name}`"), span),
                }
            }
            HirExpr::Index { object, ty, .. } if matches!(object.ty(), Type::Pointer(_)) => {
                let v = self.expr(value)?;
                let address = self.place(target)?;
                let ty = self.module.ty(ty, span)?;
                let v = self.convert(v, ty, span)?;
                self.store(Val { v, ty }, address, 0);
            }
            HirExpr::Index { object, index, .. } if is_numeric_list(object.ty()) => {
                let list = self.expr(object)?;
                let index = self.index(index)?;
                let v = self.expr(value)?;
                let v = self.convert(v, Ty::F64, span)?;
                let address = self.number_place(object, list, index);
                self.b.ins().store(flags(), v, address, 0);
            }
            HirExpr::MemberAccess { object, member, .. } => {
                let v = self.expr(value)?;
                let object = self.expr(object)?;
                let (ty, offset) = self.field(object, member, span)?;
                let v = self.convert(v, ty, span)?;
                self.store(Val { v, ty }, object.v, offset);
            }
            _ => return self.fail("the native backend cannot assign to this yet", span),
        }
        Ok(())
    }

    fn return_value(&mut self, value: Option<&'a HirExpr>, span: Span) -> Res<()> {
        if let Some(exit) = self.exit {
            // A body placed in its caller jumps to the caller's code after it.
            let mut out = vec![];
            if self.result != Ty::Void {
                let v = match value {
                    Some(expr) => {
                        let v = self.expr(expr)?;
                        self.convert(v, self.result, span)?
                    }
                    None => self.zero(self.result),
                };
                out.push(ir::BlockArg::Value(v));
            } else if let Some(expr) = value {
                self.expr(expr)?;
            }
            self.b.ins().jump(exit, &out);
            return Ok(());
        }
        let Some(expr) = value else {
            self.leave(None);
            let zero = (self.result != Ty::Void && !self.result.is_memory())
                .then(|| self.zero(self.result));
            self.b.ins().return_(zero.as_slice());
            return Ok(());
        };
        let value = self.expr(expr)?;
        if self.result == Ty::Void {
            self.leave(None);
            self.b.ins().return_(&[]);
            return Ok(());
        }
        let v = self.convert(value, self.result, span)?;
        if let Some(block) = self.result_block {
            let created_here = match expr {
                HirExpr::Call { .. } | HirExpr::ListLiteral(..) => true,
                HirExpr::Identifier(name, _, _) => self.fresh.contains(name),
                _ => false,
            };
            let ty = self.result;
            if ty == Ty::List && !created_here {
                let word = |v| Val { v, ty: Ty::I64 };
                self.runtime("rt_list_copy", &[word(block), word(v)]);
            } else {
                self.store(Val { v, ty }, block, 0);
            }
            let keep = (ty == Ty::List).then(|| self.load(Ty::I64, block, 0).v);
            self.leave(keep);
            self.b.ins().return_(&[]);
        } else {
            self.leave((self.result == Ty::Text).then_some(v));
            self.b.ins().return_(&[v]);
        }
        Ok(())
    }

    fn match_arms(&mut self, subject: &'a HirExpr, arms: &'a [HirMatchArm]) -> Res<()> {
        let value = self.expr(subject)?;
        let Ty::Enum(_) = value.ty else {
            return self.fail(
                "the native backend matches enum values only",
                subject.span(),
            );
        };
        let end = self.b.create_block();
        for arm in arms {
            let next = self.b.create_block();
            match &arm.pattern {
                HirMatchPattern::EnumVariant {
                    enum_name,
                    variant,
                    span,
                } => {
                    let number = self.variant(enum_name, variant, *span)?;
                    let inside = self.b.create_block();
                    let same = self.b.ins().icmp_imm_s(IntCC::Equal, value.v, number);
                    self.b.ins().brif(same, inside, &[], next, &[]);
                    self.b.switch_to_block(inside);
                }
                HirMatchPattern::Wildcard { .. } => {}
            }
            self.body(&arm.body);
            self.b.ins().jump(end, &[]);
            self.b.switch_to_block(next);
        }
        self.b.ins().jump(end, &[]);
        self.b.switch_to_block(end);
        Ok(())
    }

    fn variant(&self, name: &str, variant: &str, span: Span) -> Res<i64> {
        self.module
            .enum_ids
            .get(name)
            .and_then(|&id| {
                self.module.program.enums[id]
                    .variants
                    .iter()
                    .position(|v| v.name == variant)
            })
            .map(|position| position as i64)
            .ok_or_else(|| unsupported(format!("unknown value `{name}.{variant}`"), span))
    }

    fn for_in(
        &mut self,
        key: &'a str,
        value: Option<&'a str>,
        iterable: &'a HirExpr,
        body: &'a [HirStmt],
        span: Span,
    ) -> Res<()> {
        let list = self.expr(iterable)?;
        if !matches!(list.ty, Ty::List | Ty::Nested) {
            return self.fail("the native backend loops over lists only", span);
        }
        // The loop sees the list as it was at the start, as in the C backend.
        let data = self.load(Ty::I64, list.v, 0).v;
        let length = self.load(Ty::I64, list.v, LENGTH).v;
        let counter = self.b.declare_var(types::I64);
        let zero = self.int(0);
        self.b.def_var(counter, zero);
        let head = self.b.create_block();
        let inside = self.b.create_block();
        let step = self.b.create_block();
        let out = self.b.create_block();
        self.b.ins().jump(head, &[]);
        self.b.switch_to_block(head);
        let i = self.b.use_var(counter);
        let more = self.b.ins().icmp(IntCC::UnsignedLessThan, i, length);
        self.b.ins().brif(more, inside, &[], out, &[]);
        self.b.switch_to_block(inside);
        self.scopes.push(HashMap::new());
        let element = if list.ty == Ty::List {
            let offset = self.b.ins().ishl_imm_u(i, 3);
            let address = self.b.ins().iadd(data, offset);
            let element = self.load(Ty::F64, address, 0);
            match iterable.ty() {
                Type::List(inner) if inner.is_numeric() => {
                    let ty = self.module.ty(inner, span)?;
                    Val {
                        v: self.convert(element, ty, span)?,
                        ty,
                    }
                }
                _ => element,
            }
        } else {
            let offset = self.b.ins().ishl_imm_u(i, 5);
            Val {
                v: self.b.ins().iadd(data, offset),
                ty: Ty::List,
            }
        };
        match value {
            Some(value) => {
                self.declare(key, Val { v: i, ty: Ty::I64 });
                self.declare(value, element);
            }
            None => self.declare(key, element),
        }
        self.loops.push((step, out));
        // Loop variables that are plain numbers belong to the turn.
        let element_plain = matches!(iterable.ty(), Type::List(inner) if inner.is_numeric());
        let mut own: Vec<&'a str> = vec![];
        match value {
            Some(value) => {
                own.push(key);
                if element_plain {
                    own.push(value);
                }
            }
            None if element_plain => own.push(key),
            None => {}
        }
        let mark = self.turn_mark(body, &own);
        self.marks.push(mark);
        self.body(body);
        self.release_turn();
        self.marks.pop();
        self.loops.pop();
        self.scopes.pop();
        self.b.ins().jump(step, &[]);
        self.b.switch_to_block(step);
        let i = self.b.use_var(counter);
        let next = self.b.ins().iadd_imm_s(i, 1);
        self.b.def_var(counter, next);
        self.b.ins().jump(head, &[]);
        self.b.switch_to_block(out);
        Ok(())
    }

    // ---- Expressions. ----

    /// Whether the field is an array, which stands for its address.
    fn is_array(&self, object: Val, member: &str) -> bool {
        match object.ty {
            Ty::Struct(id) => self.module.structs[id]
                .fields
                .iter()
                .any(|(name, _, _, array)| name == member && *array),
            _ => false,
        }
    }

    fn field(&self, object: Val, member: &str, span: Span) -> Res<(Ty, i32)> {
        if let Ty::Struct(id) = object.ty {
            if let Some((_, ty, offset, _)) = self.module.structs[id]
                .fields
                .iter()
                .find(|(name, _, _, _)| name == member)
            {
                return Ok((*ty, *offset));
            }
        }
        self.fail(
            format!("the native backend cannot read `.{member}` here"),
            span,
        )
    }

    fn index(&mut self, index: &'a HirExpr) -> Res<Value> {
        let value = self.expr(index)?;
        self.convert(value, Ty::I64, index.span())
    }

    /// Address of the numbers of a list in a variable, and how many.
    fn list_parts(&mut self, name: &str) -> (Value, Value) {
        if let Some(&(data, length)) = self.parts.get(name) {
            return (self.b.use_var(data), self.b.use_var(length));
        }
        let address = match self.local(name) {
            Some(Local::Memory(slot, _)) => self.b.ins().stack_addr(types::I64, slot, 0),
            Some(Local::Object(variable, _)) => self.b.use_var(variable),
            _ => unreachable!("not a list variable"),
        };
        let data = self.load(Ty::I64, address, 0).v;
        (data, self.load(Ty::I64, address, LENGTH).v)
    }

    /// Address of a number in a list, after a bounds check.
    fn number_place(&mut self, object: &'a HirExpr, list: Val, index: Value) -> Value {
        let parts = match object {
            // The name can belong to a variable outside functions again.
            HirExpr::Identifier(name, ..)
                if matches!(
                    self.local(name),
                    Some(Local::Memory(..) | Local::Object(..))
                ) =>
            {
                self.parts.get(name.as_str()).copied()
            }
            _ => None,
        };
        let Some((data, length)) = parts else {
            return self.element(list, index, 8);
        };
        let (data, length) = (self.b.use_var(data), self.b.use_var(length));
        let good = self.b.ins().icmp(IntCC::UnsignedLessThan, index, length);
        self.check(good, "rt_index_error", &[]);
        let offset = self.b.ins().ishl_imm_u(index, 3);
        self.b.ins().iadd(data, offset)
    }

    /// Address of a list element, after a bounds check.
    fn element(&mut self, list: Val, index: Value, size: i64) -> Value {
        let length = self.load(Ty::I64, list.v, LENGTH).v;
        let good = self.b.ins().icmp(IntCC::UnsignedLessThan, index, length);
        self.check(good, "rt_index_error", &[]);
        let data = self.load(Ty::I64, list.v, 0).v;
        let offset = self.b.ins().imul_imm_s(index, size);
        self.b.ins().iadd(data, offset)
    }

    fn expr(&mut self, expr: &'a HirExpr) -> Res<Val> {
        let span = expr.span();
        Ok(match expr {
            HirExpr::Identifier(name, _, _) => match self.local(name) {
                Some(Local::Scalar(variable, ty)) => Val {
                    v: self.b.use_var(variable),
                    ty,
                },
                Some(Local::Memory(slot, ty)) => Val {
                    v: self.b.ins().stack_addr(types::I64, slot, 0),
                    ty,
                },
                Some(Local::Object(variable, ty)) => Val {
                    v: self.b.use_var(variable),
                    ty,
                },
                Some(Local::Global(at, ty)) => match self.module.constants.get(name.as_str()) {
                    Some(&value) => {
                        let v = self.expr(value)?;
                        Val {
                            v: self.convert(v, ty, span)?,
                            ty,
                        }
                    }
                    None => {
                        let address = self.global(at);
                        self.load(ty, address, 0)
                    }
                },
                Some(Local::Placed(slot, ty)) => {
                    let address = self.b.ins().stack_addr(types::I64, slot, 0);
                    self.load(ty, address, 0)
                }
                None => {
                    return self.fail(
                        format!("the native backend cannot use `{name}` as a value yet"),
                        span,
                    );
                }
            },
            HirExpr::Integer(_, Type::Pointer(_), _) => Val {
                v: self.int(0),
                ty: Ty::Pointer,
            },
            HirExpr::Integer(value, ty, _) => {
                let ty = match ty {
                    Type::I32 if i32::try_from(*value).is_ok() => Ty::I32,
                    Type::U32 => Ty::U32,
                    Type::U64 | Type::UIntPtr | Type::PhysAddr | Type::VirtAddr => Ty::U64,
                    ty if ty.is_small_integer() => self.module.ty(ty, span)?,
                    _ => Ty::I64,
                };
                let bits = match ty.ir().bits() {
                    64 => *value,
                    width => *value & ((1 << width) - 1),
                };
                Val {
                    v: self.b.ins().iconst(ty.ir(), bits),
                    ty,
                }
            }
            HirExpr::Float(value, _, _) => Val {
                v: self.b.ins().f64const(*value),
                ty: Ty::F64,
            },
            HirExpr::String(value, _, _) => self.text(value),
            HirExpr::Bool(value, _, _) => Val {
                v: self.b.ins().iconst(types::I8, i64::from(*value)),
                ty: Ty::Bool,
            },
            HirExpr::ListLiteral(items, ty, _) => self.list_literal(items, ty, span)?,
            HirExpr::ObjectLiteral(items, ty, _) if !matches!(ty, Type::Struct(_)) => {
                self.json_object(items)?
            }
            HirExpr::ObjectLiteral(items, ty, _) => {
                let ty = self.module.ty(ty, span)?;
                let Ty::Struct(id) = ty else {
                    return self.fail("the native backend needs a struct type here", span);
                };
                let size = self.module.size(ty);
                let block = self.temporary(size);
                let object = Val { v: block, ty };
                // Like C, fields that are not listed start as zero.
                if items.len() < self.module.structs[id].fields.len() {
                    let zero = self.int(0);
                    for word in 0..size.div_ceil(8) as i32 {
                        self.b.ins().store(flags(), zero, block, word * 8);
                    }
                }
                for (name, value) in items {
                    let v = self.expr(value)?;
                    let (ty, offset) = self.field(object, name, span)?;
                    let v = self.convert(v, ty, value.span())?;
                    self.store(Val { v, ty }, block, offset);
                }
                object
            }
            HirExpr::EnumVariant {
                enum_name, variant, ..
            } => {
                let number = self.variant(enum_name, variant, span)?;
                Val {
                    v: self.b.ins().iconst(types::I32, number),
                    ty: Ty::Enum(self.module.enum_ids[enum_name.as_str()]),
                }
            }
            HirExpr::MemberAccess { object, member, .. } => {
                let object = self.expr(object)?;
                let (ty, offset) = self.field(object, member, span)?;
                if self.is_array(object, member) {
                    let v = self.b.ins().iadd_imm_s(object.v, i64::from(offset));
                    return Ok(Val { v, ty: Ty::Pointer });
                }
                self.load(ty, object.v, offset)
            }
            HirExpr::Index { object, ty, .. } if matches!(object.ty(), Type::Pointer(_)) => {
                let address = self.place(expr)?;
                let ty = self.module.ty(ty, span)?;
                self.load(ty, address, 0)
            }
            HirExpr::Index { object, index, .. } => {
                let list = self.expr(object)?;
                let index = self.index(index)?;
                match list.ty {
                    Ty::List => {
                        let address = self.number_place(object, list, index);
                        self.load(Ty::F64, address, 0)
                    }
                    Ty::Nested => Val {
                        v: self.element(list, index, i64::from(LIST_SIZE)),
                        ty: Ty::List,
                    },
                    _ => return self.fail("the native backend cannot index this", span),
                }
            }
            HirExpr::Call {
                callee, args, ty, ..
            } => match callee_name(callee) {
                name if name.starts_with('@') => self.special(name, args, ty, span)?,
                name => self.call_expr(name, args, span)?,
            },
            HirExpr::Binary {
                left,
                op,
                right,
                ty,
                ..
            } => self.binary(left, *op, right, ty, span)?,
        })
    }

    /// An object without a struct type is JSON text, as in the C backend.
    fn json_object(&mut self, items: &'a [(String, HirExpr)]) -> Res<Val> {
        let mut out = self.text("{");
        for (i, (key, value)) in items.iter().enumerate() {
            let comma = if i > 0 { "," } else { "" };
            let mut label = format!("{comma}\"");
            for c in key.chars() {
                match c {
                    '"' | '\\' => label.extend(['\\', c]),
                    '\n' => label.push_str("\\n"),
                    '\r' => label.push_str("\\r"),
                    '\t' => label.push_str("\\t"),
                    c if c < ' ' => label.push_str(&format!("\\u{:04x}", c as u32)),
                    c => label.push(c),
                }
            }
            label.push_str("\":");
            let label = self.text(&label);
            out = self.runtime("rt_join", &[out, label]);
            let value = self.json_value(Some(key), value)?;
            out = self.runtime("rt_join", &[out, value]);
        }
        let end = self.text("}");
        Ok(self.runtime("rt_join", &[out, end]))
    }

    fn json_value(&mut self, key: Option<&str>, value: &'a HirExpr) -> Res<Val> {
        match value {
            HirExpr::ObjectLiteral(items, ty, _) if !matches!(ty, Type::Struct(_)) => {
                return self.json_object(items);
            }
            HirExpr::ListLiteral(items, _, _) => {
                let mut out = self.text("[");
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        let comma = self.text(",");
                        out = self.runtime("rt_join", &[out, comma]);
                    }
                    let item = self.json_value(None, item)?;
                    out = self.runtime("rt_join", &[out, item]);
                }
                let end = self.text("]");
                return Ok(self.runtime("rt_join", &[out, end]));
            }
            _ => {}
        }
        let v = self.expr(value)?;
        let function = match v.ty {
            // http.request takes these two as JSON that is already written.
            Ty::Text
                if matches!(key, Some("query" | "headers"))
                    && matches!(value, HirExpr::String(..) | HirExpr::Identifier(..)) =>
            {
                return Ok(v);
            }
            Ty::Text => "rt_json_quote",
            ty if ty.is_small() || matches!(ty, Ty::I32 | Ty::I64) => "rt_text_i64",
            Ty::U32 | Ty::U64 => "rt_text_u64",
            Ty::F32 | Ty::F64 => "rt_text_f64",
            Ty::Bool => "rt_text_bool",
            _ => return self.fail("this value has no JSON form", value.span()),
        };
        Ok(self.runtime(function, &[v]))
    }

    fn list_literal(&mut self, items: &'a [HirExpr], ty: &Type, span: Span) -> Res<Val> {
        let ty = match self.module.ty(ty, span)? {
            Ty::List if items.iter().any(|i| matches!(i, HirExpr::ListLiteral(..))) => Ty::Nested,
            ty => ty,
        };
        let element = match ty {
            Ty::List => 8,
            Ty::Nested => LIST_SIZE,
            _ => return self.fail("the native backend supports lists of numbers only", span),
        };
        let mut values = vec![];
        for item in items {
            let value = self.expr(item)?;
            let wanted = if ty == Ty::List { Ty::F64 } else { Ty::List };
            values.push(Val {
                v: self.convert(value, wanted, item.span())?,
                ty: wanted,
            });
        }
        let list = self.temporary(LIST_SIZE);
        let count = self.int(items.len() as i64);
        let size = self.int(i64::from(element));
        let word = |v| Val { v, ty: Ty::I64 };
        self.runtime("rt_list_make", &[word(list), word(count), word(size)]);
        let data = self.load(Ty::I64, list, 0).v;
        for (i, value) in values.into_iter().enumerate() {
            self.store(value, data, i as i32 * element as i32);
        }
        Ok(Val { v: list, ty })
    }

    fn binary(
        &mut self,
        left: &'a HirExpr,
        op: HirBinaryOp,
        right: &'a HirExpr,
        result: &Type,
        span: Span,
    ) -> Res<Val> {
        use HirBinaryOp as Op;
        if matches!(op, Op::And | Op::Or) {
            // The right side runs only when it can change the answer.
            let a = self.expr(left)?;
            let a = self.convert(a, Ty::Bool, span)?;
            let more = self.b.create_block();
            let end = self.b.create_block();
            let answer = self.b.append_block_param(end, types::I8);
            let known = self.b.ins().iconst(types::I8, i64::from(op == Op::Or));
            match op {
                Op::And => self.b.ins().brif(a, more, &[], end, &[known.into()]),
                _ => self.b.ins().brif(a, end, &[known.into()], more, &[]),
            };
            self.b.switch_to_block(more);
            let b = self.expr(right)?;
            let b = self.convert(b, Ty::Bool, span)?;
            // The operand can be any non-zero byte; the answer is 0 or 1.
            self.b.ins().jump(end, &[b.into()]);
            self.b.switch_to_block(end);
            return Ok(Val {
                v: answer,
                ty: Ty::Bool,
            });
        }
        let a = self.expr(left)?;
        let b = self.expr(right)?;
        let compare = match op {
            Op::Equal => Some((IntCC::Equal, IntCC::Equal, FloatCC::Equal)),
            Op::NotEqual => Some((IntCC::NotEqual, IntCC::NotEqual, FloatCC::NotEqual)),
            Op::Less => Some((
                IntCC::SignedLessThan,
                IntCC::UnsignedLessThan,
                FloatCC::LessThan,
            )),
            Op::LessEqual => Some((
                IntCC::SignedLessThanOrEqual,
                IntCC::UnsignedLessThanOrEqual,
                FloatCC::LessThanOrEqual,
            )),
            Op::Greater => Some((
                IntCC::SignedGreaterThan,
                IntCC::UnsignedGreaterThan,
                FloatCC::GreaterThan,
            )),
            Op::GreaterEqual => Some((
                IntCC::SignedGreaterThanOrEqual,
                IntCC::UnsignedGreaterThanOrEqual,
                FloatCC::GreaterThanOrEqual,
            )),
            _ => None,
        };
        let boolean = |v| Val { v, ty: Ty::Bool };
        if a.ty == Ty::Text && b.ty == Ty::Text {
            if op == Op::Add {
                return Ok(self.runtime("rt_join", &[a, b]));
            }
            if let Some((signed, _, _)) = compare {
                let order = self.runtime("rt_compare", &[a, b]);
                return Ok(boolean(self.b.ins().icmp_imm_s(signed, order.v, 0)));
            }
        }
        if let (Ty::Enum(x), Ty::Enum(y), Some((signed, _, _))) = (a.ty, b.ty, compare) {
            if x == y {
                return Ok(boolean(self.b.ins().icmp(signed, a.v, b.v)));
            }
        }
        if a.ty == Ty::Pointer {
            return self.pointer_arithmetic(left.ty(), a, op, b, span);
        }
        if !a.ty.is_number() || !b.ty.is_number() {
            return self.fail("the native backend cannot combine these values", span);
        }
        if matches!(op, Op::ShiftLeft | Op::ShiftRight) {
            return self.shift(a, op == Op::ShiftLeft, b, right, span);
        }
        let mut ty = common(a.ty, b.ty);
        if compare.is_none() && !ty.is_float() {
            // Compute in the width of the result, so nothing is lost.
            if let Ok(wanted) = self.module.ty(result, span) {
                if wanted.is_number() && !wanted.is_float() {
                    ty = common(ty, wanted);
                }
            }
        }
        let x = self.convert(a, ty, span)?;
        let y = self.convert(b, ty, span)?;
        if let Some((signed, unsigned, float)) = compare {
            return Ok(boolean(if ty.is_float() {
                self.b.ins().fcmp(float, x, y)
            } else if ty.is_unsigned() {
                self.b.ins().icmp(unsigned, x, y)
            } else {
                self.b.ins().icmp(signed, x, y)
            }));
        }
        let v = if ty.is_float() {
            match op {
                Op::Add => self.b.ins().fadd(x, y),
                Op::Subtract => self.b.ins().fsub(x, y),
                Op::Multiply => self.b.ins().fmul(x, y),
                Op::Divide => self.b.ins().fdiv(x, y),
                _ => return self.fail("this operator needs whole numbers", span),
            }
        } else {
            let constant = |e: &HirExpr| match e {
                HirExpr::Integer(n, ..) => Some(*n),
                _ => None,
            };
            let wide = matches!(ty, Ty::I64 | Ty::U64 | Ty::I32 | Ty::U32);
            match op {
                Op::Add => self.b.ins().iadd(x, y),
                Op::Subtract => self.b.ins().isub(x, y),
                // Times 2^k + 1 or 2^k - 1: a shift and an add, which take
                // 2 cycles where a multiplication takes 3 (the same bits).
                Op::Multiply if wide && (constant(right).is_some() || constant(left).is_some()) => {
                    let (n, other) = match constant(right) {
                        Some(n) => (n, x),
                        None => (constant(left).unwrap_or(0), y),
                    };
                    let up = n.wrapping_sub(1);
                    let down = n.wrapping_add(1);
                    if n > 2 && up & (up - 1) == 0 {
                        let shifted = self
                            .b
                            .ins()
                            .ishl_imm_u(other, i64::from(up.trailing_zeros()));
                        self.b.ins().iadd(shifted, other)
                    } else if n > 2 && down & (down - 1) == 0 {
                        let shifted = self
                            .b
                            .ins()
                            .ishl_imm_u(other, i64::from(down.trailing_zeros()));
                        self.b.ins().isub(shifted, other)
                    } else {
                        self.b.ins().imul(x, y)
                    }
                }
                Op::Multiply => self.b.ins().imul(x, y),
                // Keeping the low 8, 16 or 32 bits is a zero extension,
                // without a constant to load.
                Op::BitAnd
                    if matches!(ty, Ty::I64 | Ty::U64)
                        && matches!(constant(right), Some(0xFF | 0xFFFF | 0xFFFF_FFFF)) =>
                {
                    let narrow = match constant(right) {
                        Some(0xFF) => types::I8,
                        Some(0xFFFF) => types::I16,
                        _ => types::I32,
                    };
                    let low = self.b.ins().ireduce(narrow, x);
                    self.b.ins().uextend(types::I64, low)
                }
                Op::BitAnd => self.b.ins().band(x, y),
                Op::BitOr => self.b.ins().bor(x, y),
                Op::BitXor => self.b.ins().bxor(x, y),
                _ => self.divide(x, y, ty, op == Op::Divide, right),
            }
        };
        if result.is_small_integer() {
            let to = self.module.ty(result, span)?;
            let v = self.convert(Val { v, ty }, to, span)?;
            return Ok(Val { v, ty: to });
        }
        Ok(Val { v, ty })
    }

    /// Whole-number `/` and `%`. Division by zero stops the program, and the
    /// one overflowing case, the smallest number over -1, wraps.
    fn divide(&mut self, x: Value, y: Value, ty: Ty, quotient: bool, right: &HirExpr) -> Value {
        let known = matches!(right, HirExpr::Integer(n, _, _) if *n != 0 && *n != -1);
        if !known {
            let good = self.b.ins().icmp_imm_s(IntCC::NotEqual, y, 0);
            let failure = match quotient {
                true => "rt_divide_error",
                false => "rt_remainder_error",
            };
            self.check(good, failure, &[]);
        }
        if ty.is_unsigned() {
            return match quotient {
                true => self.b.ins().udiv(x, y),
                false => self.b.ins().urem(x, y),
            };
        }
        if known {
            return match quotient {
                true => self.b.ins().sdiv(x, y),
                false => self.b.ins().srem(x, y),
            };
        }
        let minus = self.b.ins().icmp_imm_s(IntCC::Equal, y, -1);
        let one = self.b.ins().iconst(ty.ir(), 1);
        let divisor = self.b.ins().select(minus, one, y);
        if quotient {
            let normal = self.b.ins().sdiv(x, divisor);
            let negated = self.b.ins().ineg(x);
            self.b.ins().select(minus, negated, normal)
        } else {
            // Anything modulo 1 or -1 is zero.
            self.b.ins().srem(x, divisor)
        }
    }

    fn shift(&mut self, a: Val, left: bool, b: Val, count: &HirExpr, span: Span) -> Res<Val> {
        if a.ty.is_float() || a.ty == Ty::Bool {
            return self.fail("shifts need whole numbers", span);
        }
        let n = self.convert(b, Ty::I64, span)?;
        let width = i64::from(a.ty.ir().bits());
        if !matches!(count, HirExpr::Integer(n, _, _) if (0..width).contains(n)) {
            let good = self.b.ins().icmp_imm_u(IntCC::UnsignedLessThan, n, width);
            let word = |v| Val { v, ty: Ty::I64 };
            let limit = self.int(width - 1);
            self.check(good, "rt_shift_error", &[word(n), word(limit)]);
        }
        if a.ty.is_small() {
            let wide = self.convert(a, Ty::I32, span)?;
            let v = match left {
                true => self.b.ins().ishl(wide, n),
                false => self.b.ins().sshr(wide, n),
            };
            let v = self.convert(Val { v, ty: Ty::I32 }, a.ty, span)?;
            return Ok(Val { v, ty: a.ty });
        }
        let v = match (left, a.ty.is_unsigned()) {
            (true, _) => self.b.ins().ishl(a.v, n),
            (false, true) => self.b.ins().ushr(a.v, n),
            (false, false) => self.b.ins().sshr(a.v, n),
        };
        Ok(Val { v, ty: a.ty })
    }

    fn call_expr(&mut self, name: &str, args: &'a [HirExpr], span: Span) -> Res<Val> {
        let word = |v| Val { v, ty: Ty::I64 };
        // Special operations of runtime.agi come before its own functions,
        // because it declares placeholders for them.
        if self.unit == Unit::Runtime {
            if let Some(value) = self.runtime_operation(name, args, span)? {
                return Ok(value);
            }
        }
        // macOS has no stable system calls: the runtime's Linux calls go to
        // libSystem through mac_syscall.
        let name = if self.unit == Unit::Runtime
            && name == "rt_syscall"
            && self.module.target.os == Os::MacOs
        {
            "mac_syscall"
        } else {
            name
        };
        if let Some(function) = find(self.module.unit(self.unit), name) {
            let raw = args;
            let args = self.args(args)?;
            let code = self.unit == Unit::Runtime && is_stub(name);
            let runtime = self.unit == Unit::Runtime;
            if let Some(value) = self.list_method(function, &args, raw, span)? {
                return Ok(value);
            }
            if let Some(value) = vector::short(function, runtime).filter(|_| !code) {
                if let Some(value) = self.in_place(function, value, &args, span)? {
                    return Ok(value);
                }
            }
            // A looped function calls itself once in place (lower/tail.rs):
            // half the calls again, as C compilers do.
            if self.unit == Unit::Program && name == self.name && self.depth == 0 {
                if let Some(&looped) = self.module.looped.get(name) {
                    if let Some(value) = self.inline_body(looped, &args, span)? {
                        return Ok(value);
                    }
                }
            }
            let module = &*self.module;
            let calls = |name: &str| {
                if find(module.program, name).is_some() {
                    !module
                        .allocating
                        .contains(&(Unit::Program, name.to_string()))
                } else {
                    never_allocates(name) && !matches!(name, "print" | "co_yield" | "co_resume")
                }
            };
            if self.unit == Unit::Program && vector::small_leaf(function, &calls) && self.depth < 2
            {
                if let Some(value) = self.inline_body(function, &args, span)? {
                    return Ok(value);
                }
            }
            return self.call(self.unit, name, &args, span);
        }
        if self.unit == Unit::Program {
            let program = self.module.program;
            if let Some(function) = program.externs.iter().find(|f| f.name == name) {
                return self.outside_call(function, args, span);
            }
        }
        if name == "print" {
            for arg in args {
                let value = self.expr(arg)?;
                let function = match value.ty {
                    ty if ty.is_small() || matches!(ty, Ty::I32 | Ty::I64) => "rt_print_i64",
                    Ty::U32 | Ty::U64 => "rt_print_u64",
                    Ty::F32 | Ty::F64 => "rt_print_f64",
                    Ty::Bool => "rt_print_bool",
                    Ty::Text => "rt_print",
                    _ => {
                        return self
                            .fail("print shows text, numbers and true or false", arg.span());
                    }
                };
                self.runtime(function, &[value]);
            }
            return Ok(Val {
                v: self.int(0),
                ty: Ty::Void,
            });
        }
        if name == "to_string" && args.len() == 1 {
            let value = self.expr(&args[0])?;
            let function = match value.ty {
                ty if ty.is_small() || matches!(ty, Ty::I32 | Ty::I64) => "rt_text_i64",
                Ty::U32 | Ty::U64 => "rt_text_u64",
                Ty::F32 | Ty::F64 => "rt_text_f64",
                Ty::Bool => "rt_text_bool",
                Ty::Text => return Ok(value),
                _ => return self.fail("this value has no text form", span),
            };
            return Ok(self.runtime(function, &[value]));
        }
        if let Some(function) = statistic_name(name) {
            return self.statistic(function, args, span);
        }
        if self.module.target.os.is_bare() && name.starts_with("file_") {
            return self.fail(format!("`{name}` needs an operating system"), span);
        }
        if let Some(function) = runtime_list_name(name) {
            let mut values = vec![word(self.temporary(LIST_SIZE))];
            values.extend(self.args(args)?);
            for value in &mut values {
                if value.ty == Ty::List {
                    value.ty = Ty::I64;
                }
            }
            // A product for the processor needs no library.
            let function = match (function, args.last()) {
                ("rt_matmul", Some(HirExpr::Integer(0, _, _))) => "rt_matmul_cpu",
                _ => function,
            };
            self.call(Unit::Runtime, function, &values, span)?;
            return Ok(Val {
                v: values[0].v,
                ty: Ty::List,
            });
        }
        if self.module.target.os.is_bare() && needs_system(name) {
            return self.fail(format!("`{name}` needs an operating system"), span);
        }
        if name == "task_spawn" {
            let [HirExpr::Identifier(worker, _, _), input] = args else {
                return self.fail("task_spawn needs a function and a number", span);
            };
            let Some(id) = self.module.function(self.unit, worker) else {
                return self.fail(format!("unknown function `{worker}`"), span);
            };
            let worker = word(self.symbol(0, id));
            let input = self.expr(input)?;
            return self.call(Unit::Runtime, "rt_task_spawn", &[worker, input], span);
        }
        if let Some((function, op)) = training_operation(name) {
            let mut values = vec![word(self.int(op))];
            values.extend(self.args(args)?);
            let count = if function == "rt_ad_op" { 4 } else { 2 };
            while values.len() < count {
                values.push(word(self.int(0)));
            }
            return self.call(Unit::Runtime, function, &values, span);
        }
        // The vector routines are generated in place, as C inlines them.
        if let Some(value) = self.vector_in_place(name, args)? {
            return Ok(value);
        }
        if let Some(function) = runtime_name(name) {
            let mut args = self.args(args)?;
            // The runtime takes lists by address.
            for arg in &mut args {
                if arg.ty == Ty::List {
                    arg.ty = Ty::I64;
                }
            }
            return self.call(Unit::Runtime, function, &args, span);
        }
        let values = match name {
            "len" | "append" | "str_from_bytes" | "file_write_bytes" | "file_append_bytes"
            | "abs" | "sqrt" | "floor" | "ceil" | "trunc" | "fract" | "is_nan" | "is_finite"
            | "is_infinite" | "to_f64" => self.args(args)?,
            _ if name.starts_with("hw_") && self.module.target.os.is_bare() => {
                return self.hardware(name, args, span);
            }
            "load_le64" => {
                if let Some(value) = self.memory_operation(name, args, span)? {
                    return Ok(value);
                }
                return self.fail("load_le64 could not be built", span);
            }
            _ if name.starts_with("hw_") => {
                return self.fail(
                    format!("`{name}` works only in kernels and the programs they load"),
                    span,
                );
            }
            "" => return self.fail("the native backend cannot call this", span),
            _ => {
                return self.fail(
                    format!("the native backend does not support `{name}` yet"),
                    span,
                );
            }
        };
        match (name, values.as_slice()) {
            ("len", [list]) if matches!(list.ty, Ty::List | Ty::Nested) => {
                Ok(self.load(Ty::I64, list.v, LENGTH))
            }
            ("append", [list, value]) if list.ty == Ty::List => {
                let value = Val {
                    v: self.convert(*value, Ty::F64, span)?,
                    ty: Ty::F64,
                };
                // Usually there is room; only growing needs a call.
                let count = self.load(Ty::I64, list.v, LENGTH).v;
                let room = self.load(Ty::I64, list.v, LENGTH + 8).v;
                let [quick, slow, done] = [0; 3].map(|_| self.b.create_block());
                self.b.set_cold_block(slow);
                let fits = self.b.ins().icmp(IntCC::SignedLessThan, count, room);
                self.b.ins().brif(fits, quick, &[], slow, &[]);
                self.b.switch_to_block(slow);
                self.runtime("rt_list_append", &[word(list.v), value]);
                self.b.ins().jump(done, &[]);
                self.b.switch_to_block(quick);
                let data = self.load(Ty::I64, list.v, 0).v;
                let offset = self.b.ins().ishl_imm_u(count, 3);
                let address = self.b.ins().iadd(data, offset);
                self.b.ins().store(flags(), value.v, address, 0);
                let more = self.b.ins().iadd_imm_s(count, 1);
                self.b.ins().store(flags(), more, list.v, LENGTH);
                self.b.ins().jump(done, &[]);
                self.b.switch_to_block(done);
                Ok(Val {
                    v: self.int(0),
                    ty: Ty::Void,
                })
            }
            ("str_from_bytes", [list]) if list.ty == Ty::List => {
                Ok(self.runtime("rt_str_from_bytes", &[word(list.v)]))
            }
            ("file_write_bytes" | "file_append_bytes", [path, list]) if list.ty == Ty::List => {
                let mode = self.int(if name == "file_write_bytes" { 1 } else { 2 });
                Ok(self.runtime("rt_file_write", &[*path, word(list.v), word(mode)]))
            }
            (_, [value]) if value.ty.is_number() => {
                let x = self.convert(*value, Ty::F64, span)?;
                let infinity = self.b.ins().f64const(f64::INFINITY);
                let size = self.b.ins().fabs(x);
                let decimal = |v| Val { v, ty: Ty::F64 };
                let boolean = |v| Val { v, ty: Ty::Bool };
                Ok(match name {
                    "abs" => decimal(size),
                    "sqrt" => decimal(self.b.ins().sqrt(x)),
                    "floor" => decimal(self.whole(name, x)),
                    "ceil" => decimal(self.whole(name, x)),
                    "trunc" => decimal(self.whole(name, x)),
                    "to_f64" => decimal(x),
                    "fract" => {
                        let whole = self.whole("floor", x);
                        decimal(self.b.ins().fsub(x, whole))
                    }
                    "is_nan" => boolean(self.b.ins().fcmp(FloatCC::Unordered, x, x)),
                    "is_finite" => boolean(self.b.ins().fcmp(FloatCC::LessThan, size, infinity)),
                    "is_infinite" => boolean(self.b.ins().fcmp(FloatCC::Equal, size, infinity)),
                    _ => return self.fail(format!("`{name}` cannot be used like this"), span),
                })
            }
            _ => self.fail(format!("`{name}` cannot be used with these values"), span),
        }
    }

    /// Bare targets run on any x86-64 CPU, which may lack rounding
    /// instructions, so the runtime does it there.
    fn whole(&mut self, name: &str, x: Value) -> Value {
        if self.module.target.os.is_bare() {
            let x = Val { v: x, ty: Ty::F64 };
            return self.runtime(&format!("rt_{name}"), &[x]).v;
        }
        match name {
            "floor" => self.b.ins().floor(x),
            "ceil" => self.b.ins().ceil(x),
            _ => self.b.ins().trunc(x),
        }
    }

    /// The hw_ builtins, for kernels and their programs.
    fn hardware(&mut self, name: &str, args: &'a [HirExpr], span: Span) -> Res<Val> {
        if let ("hw_fn_addr", [HirExpr::Identifier(function, _, _)]) = (name, args) {
            let Some(id) = self.module.function(self.unit, function) else {
                return self.fail(format!("unknown function `{function}`"), span);
            };
            return Ok(Val {
                v: self.symbol(0, id),
                ty: Ty::I64,
            });
        }
        if let Some(value) = self.memory_operation(name, args, span)? {
            return Ok(value);
        }
        let args = self.args(args)?;
        self.call(Unit::Runtime, name, &args, span)
    }

    fn args(&mut self, args: &'a [HirExpr]) -> Res<Vec<Val>> {
        args.iter().map(|arg| self.expr(arg)).collect()
    }

    /// `mean(list)` or `mean(a, b, c)`; the last argument of quantile and
    /// percentile is the position.
    fn statistic(&mut self, function: &str, args: &'a [HirExpr], span: Span) -> Res<Val> {
        let mut values = self.args(args)?;
        let position = match function {
            "rt_quantile" | "rt_percentile" if values.len() >= 2 => values.pop(),
            "rt_quantile" | "rt_percentile" => {
                return self.fail("this needs values and a position", span);
            }
            _ => None,
        };
        let word = |v| Val { v, ty: Ty::I64 };
        let mut call = match values.as_slice() {
            [list] if list.ty == Ty::List => {
                let data = self.load(Ty::I64, list.v, 0);
                vec![data, self.load(Ty::I64, list.v, LENGTH)]
            }
            _ => {
                let block = self.temporary(8 * values.len().max(1) as u32);
                for (i, &value) in values.iter().enumerate() {
                    let v = self.convert(value, Ty::F64, span)?;
                    self.b.ins().store(flags(), v, block, i as i32 * 8);
                }
                vec![word(block), word(self.int(values.len() as i64))]
            }
        };
        if let Some(position) = position {
            let v = self.convert(position, Ty::F64, span)?;
            call.push(Val { v, ty: Ty::F64 });
        }
        Ok(self.runtime(function, &call))
    }

    fn memory_operation(
        &mut self,
        name: &str,
        args: &'a [HirExpr],
        span: Span,
    ) -> Res<Option<Val>> {
        let word = |v| Val { v, ty: Ty::I64 };
        // Device registers and memory shared with interrupts must be read and
        // written exactly as the source says.
        let flags = match self.unit {
            Unit::Program => ir::MemFlagsData::new().with_volatile(true),
            Unit::Runtime => flags(),
        };
        if let Some(bits @ ("8" | "16" | "32" | "64")) = name.strip_prefix("hw_read") {
            let args = self.args(args)?;
            let address = args[0].v;
            let v = match bits {
                "8" => self.b.ins().uload8(types::I64, flags, address, 0),
                "16" => self.b.ins().uload16(types::I64, flags, address, 0),
                "32" => self.b.ins().uload32(flags, address, 0),
                _ => self.b.ins().load(types::I64, flags, address, 0),
            };
            return Ok(Some(word(v)));
        }
        if let Some(bits @ ("8" | "16" | "32" | "64")) = name.strip_prefix("hw_write") {
            let args = self.args(args)?;
            let value = self.convert(args[1], Ty::I64, span)?;
            let address = args[0].v;
            match bits {
                "8" => self.b.ins().istore8(flags, value, address, 0),
                "16" => self.b.ins().istore16(flags, value, address, 0),
                "32" => self.b.ins().istore32(flags, value, address, 0),
                _ => self.b.ins().store(flags, value, address, 0),
            };
            return Ok(Some(Val {
                v: address,
                ty: Ty::Void,
            }));
        }
        if let Some(bytes @ ("32" | "64")) = name.strip_prefix("hw_move") {
            // 32 or 64 bytes through vector registers: all of it is read
            // before any is written, so the ranges may overlap.
            let args = self.args(args)?;
            let (to, from) = (args[0].v, args[1].v);
            let parts: i32 = if bytes == "32" { 2 } else { 4 };
            let held: Vec<Value> = (0..parts)
                .map(|i| self.b.ins().load(types::I8X16, flags, from, i * 16))
                .collect();
            for (i, part) in held.into_iter().enumerate() {
                self.b.ins().store(flags, part, to, i as i32 * 16);
            }
            return Ok(Some(Val {
                v: to,
                ty: Ty::Void,
            }));
        }
        if name == "load_le64" {
            // Any alignment: x86-64 and ARM64 read unaligned words.
            let args = self.args(args)?;
            let at = self.convert(args[1], Ty::I64, span)?;
            let address = self.b.ins().iadd(args[0].v, at);
            let v = self
                .b
                .ins()
                .load(types::I64, ir::MemFlagsData::new(), address, 0);
            return Ok(Some(Val { v, ty: Ty::I64 }));
        }
        if name == "hw_str_addr" {
            return Ok(Some(word(self.expr(&args[0])?.v)));
        }
        Ok(None)
    }

    fn runtime_operation(
        &mut self,
        name: &str,
        args: &'a [HirExpr],
        span: Span,
    ) -> Res<Option<Val>> {
        let word = |v| Val { v, ty: Ty::I64 };
        if let Some(value) = self.memory_operation(name, args, span)? {
            return Ok(Some(value));
        }
        // Calls that the kernel itself answers.
        if let Some(function) = name.strip_prefix("rt_kernel") {
            if self.module.target.os != Os::Kernel {
                return Ok(Some(word(self.int(0))));
            }
            let args = self.args(args)?;
            let value = self.call(Unit::Program, &format!("kernel{function}"), &args, span)?;
            return Ok(Some(word(value.v)));
        }
        Ok(Some(match name {
            "rt_text" => Val {
                v: self.expr(&args[0])?.v,
                ty: Ty::Text,
            },
            "rt_bits" => {
                let v = self.expr(&args[0])?.v;
                word(self.b.ins().bitcast(types::I64, ir::MemFlagsData::new(), v))
            }
            "rt_float" => {
                let v = self.expr(&args[0])?.v;
                Val {
                    v: self.b.ins().bitcast(types::F64, ir::MemFlagsData::new(), v),
                    ty: Ty::F64,
                }
            }
            "rt_whole" => {
                let v = self.expr(&args[0])?.v;
                word(self.b.ins().fcvt_to_sint_sat(types::I64, v))
            }
            "rt_signed" => word(self.expr(&args[0])?.v),
            "rt_leading_zeros" => {
                let v = self.expr(&args[0])?.v;
                word(self.b.ins().clz(v))
            }
            "rt_high_product" => {
                let args = self.args(args)?;
                word(self.b.ins().umulhi(args[0].v, args[1].v))
            }
            "rt_state" => word(self.task_state()),
            "rt_global" => word(self.symbol(2, 0)),
            "rt_threaded" => Val {
                v: self
                    .b
                    .ins()
                    .iconst(types::I8, i64::from(self.module.threaded)),
                ty: Ty::Bool,
            },
            "rt_swap" => {
                let args = self.args(args)?;
                let flags = ir::MemFlagsData::trusted();
                word(self.b.ins().atomic_rmw(
                    types::I64,
                    flags,
                    ir::AtomicRmwOp::Xchg,
                    args[0].v,
                    args[1].v,
                ))
            }
            "rt_store" => {
                let args = self.args(args)?;
                self.b
                    .ins()
                    .atomic_store(ir::MemFlagsData::trusted(), args[1].v, args[0].v);
                Val {
                    v: args[0].v,
                    ty: Ty::Void,
                }
            }
            "rt_load32" => {
                let address = self.expr(&args[0])?.v;
                let v = self
                    .b
                    .ins()
                    .atomic_load(types::I32, ir::MemFlagsData::trusted(), address);
                word(self.b.ins().uextend(types::I64, v))
            }
            "hw_fn_addr" => {
                let HirExpr::Identifier(function, _, _) = &args[0] else {
                    return self.fail("hw_fn_addr needs a function", span);
                };
                let id = self.module.function(Unit::Runtime, function).unwrap();
                word(self.symbol(0, id))
            }
            "rt_call" => {
                let args = self.args(args)?;
                let mut signature = Signature::new(CallConv::SystemV);
                signature.params.push(AbiParam::new(types::I64));
                signature.returns.push(AbiParam::new(types::I64));
                let signature = self.b.import_signature(signature);
                let call = self
                    .b
                    .ins()
                    .call_indirect(signature, args[0].v, &[args[1].v]);
                word(self.b.inst_results(call)[0])
            }
            // Address of a C library function from LOADER_IMPORTS, or of a
            // kernel32 function.
            "rt_import" => {
                self.module.loads = true;
                let args = self.args(args)?;
                let number = self.convert(args[0], Ty::I64, span)?;
                if !matches!(self.module.target.os, Os::Linux | Os::Windows) {
                    return Ok(Some(word(self.int(0))));
                }
                let table = self.symbol(3, 0);
                let offset = self.b.ins().ishl_imm_u(number, 3);
                let entry = self.b.ins().iadd(table, offset);
                word(self.b.ins().load(types::I64, flags(), entry, 0))
            }
            // Calls a function of another language with up to 7 numbers.
            "rt_foreign" => {
                let args = self.args(args)?;
                let mut signature = Signature::new(match self.module.target.os {
                    Os::Windows => CallConv::WindowsFastcall,
                    Os::MacOs => CallConv::AppleAarch64,
                    _ => CallConv::SystemV,
                });
                let mut values = vec![];
                for &arg in &args {
                    values.push(self.convert(arg, Ty::I64, span)?);
                }
                signature
                    .params
                    .extend(vec![AbiParam::new(types::I64); values.len() - 1]);
                signature.returns.push(AbiParam::new(types::I64));
                let signature = self.b.import_signature(signature);
                let call = self
                    .b
                    .ins()
                    .call_indirect(signature, values[0], &values[1..]);
                word(self.b.inst_results(call)[0])
            }
            "rt_library_place" => {
                let place = self.module.library.clone();
                let id = self.module.text(&place);
                Val {
                    v: self.symbol(1, id),
                    ty: Ty::Text,
                }
            }
            "rt_exp_table" => {
                let bytes: Vec<u8> = tables::EXP_TABLE
                    .iter()
                    .flat_map(|v| v.to_le_bytes())
                    .collect();
                let id = self.module.bytes("exp", bytes);
                word(self.symbol(1, id))
            }
            "rt_write_f32" => {
                let args = self.args(args)?;
                let small = self.b.ins().fdemote(types::F32, args[1].v);
                self.b.ins().store(flags(), small, args[0].v, 0);
                Val {
                    v: self.int(0),
                    ty: Ty::Void,
                }
            }
            "rt_read_f32" => {
                let args = self.args(args)?;
                let small = self.b.ins().load(types::F32, flags(), args[0].v, 0);
                Val {
                    v: self.b.ins().fpromote(types::F64, small),
                    ty: Ty::F64,
                }
            }
            "simd_dot64" | "simd_dot32" => {
                let args = self.args(args)?;
                let single = name == "simd_dot32";
                Val {
                    v: self.vector_dot(args[0].v, args[1].v, args[2].v, single),
                    ty: Ty::F64,
                }
            }
            "simd_add64" | "simd_add32" => {
                let args = self.args(args)?;
                let single = name == "simd_add32";
                self.vector_add([0, 1, 2, 3, 4, 5].map(|i| args[i].v), single);
                Val {
                    v: self.int(0),
                    ty: Ty::Void,
                }
            }
            "rt_heap" => word(self.symbol(4, 0)),
            "rt_heap_size" => word(self.int(match self.module.target.os {
                Os::Kernel => crate::kernel::KERNEL_HEAP as i64,
                _ => crate::kernel::PROGRAM_HEAP as i64,
            })),
            "rt_os" => {
                let number = match (self.module.target.os, self.module.target.arch) {
                    (Os::Windows, _) => 1,
                    (Os::Kernel, _) => 3,
                    (Os::Agi, _) => 4,
                    (_, Arch::Aarch64) => 2,
                    _ => 0,
                };
                word(self.int(number))
            }
            "rt_main" => {
                let status = self.call(Unit::Program, "main", &[], span)?;
                match status.ty {
                    Ty::Void => word(self.int(0)),
                    _ => word(self.convert(status, Ty::I64, span)?),
                }
            }
            // Calls a kernel32 function by its number in link.rs.
            "rt_macos" => {
                if self.module.target.os != Os::MacOs {
                    return Ok(Some(word(self.int(0))));
                }
                let args = self.args(args)?;
                let table = self.symbol(3, 0);
                let number = self.convert(args[0], Ty::I64, span)?;
                let offset = self.b.ins().ishl_imm_u(number, 3);
                let entry = self.b.ins().iadd(table, offset);
                let function = self.b.ins().load(types::I64, flags(), entry, 0);
                // Nine words: eight in registers and one on the stack, where
                // Apple's ABI expects the first extra argument of a variadic
                // function such as openat.
                let mut signature = Signature::new(CallConv::AppleAarch64);
                let mut values = vec![];
                for &arg in &args[1..] {
                    signature.params.push(AbiParam::new(types::I64));
                    values.push(self.convert(arg, Ty::I64, span)?);
                }
                signature.returns.push(AbiParam::new(types::I64));
                let signature = self.b.import_signature(signature);
                let call = self.b.ins().call_indirect(signature, function, &values);
                word(self.b.inst_results(call)[0])
            }
            "rt_windows" => {
                if self.module.target.os != Os::Windows {
                    return Ok(Some(word(self.int(0))));
                }
                let args = self.args(args)?;
                let table = self.symbol(3, 0);
                // Socket functions are numbered from 64 and have their own table,
                // after the empty entry that ends the first.
                let number = self.convert(args[0], Ty::I64, span)?;
                let first = crate::link::IMPORTS.len() as i64 + 1;
                let moved = self.b.ins().iadd_imm_s(number, first - 64);
                let socket = self.b.ins().icmp_imm_s(IntCC::SignedLessThan, number, 64);
                let number = self.b.ins().select(socket, number, moved);
                let offset = self.b.ins().ishl_imm_u(number, 3);
                let entry = self.b.ins().iadd(table, offset);
                let function = self.b.ins().load(types::I64, flags(), entry, 0);
                let mut signature = Signature::new(CallConv::WindowsFastcall);
                let mut values = vec![];
                for &arg in &args[1..] {
                    signature.params.push(AbiParam::new(types::I64));
                    values.push(self.convert(arg, Ty::I64, span)?);
                }
                signature.returns.push(AbiParam::new(types::I64));
                let signature = self.b.import_signature(signature);
                let call = self.b.ins().call_indirect(signature, function, &values);
                word(self.b.inst_results(call)[0])
            }
            _ => return Ok(None),
        }))
    }
}

/// The type C would compute in for two numbers.
fn common(a: Ty, b: Ty) -> Ty {
    if a.is_float() || b.is_float() {
        return if a == Ty::F32 && b == Ty::F32 {
            Ty::F32
        } else {
            Ty::F64
        };
    }
    let rank = |ty| match ty {
        Ty::U64 => 4,
        Ty::I64 => 3,
        Ty::U32 => 2,
        _ => 1,
    };
    match rank(a).max(rank(b)) {
        4 => Ty::U64,
        3 => Ty::I64,
        2 => Ty::U32,
        _ => Ty::I32,
    }
}
