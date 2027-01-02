use agilang_ast::{
    BinaryOp, EnumDecl, Expr, Function, MatchPattern, Program, Stmt, StructDecl, StructKind,
    TypeAliasDecl, TypeRef,
};
use agilang_diagnostics::Diagnostic;
use agilang_ir::{
    HirBinaryOp, HirEnum, HirEnumVariant, HirExpr, HirFunction, HirMatchArm, HirMatchPattern,
    HirParameter, HirProgram, HirStmt, HirStruct, HirStructField, HirTypeAlias,
};
use agilang_source::Span;
use agilang_symbols::{Symbol, SymbolKind, SymbolTable};
use agilang_types::{FunctionType, Type};
use std::collections::HashMap;

mod closures;
mod generics;
mod ownership;
mod ownership_names;
mod protocols;
mod sugar;

pub struct Analyser {
    scopes: Vec<SymbolTable>,
    errors: Vec<Diagnostic>,
    current_return_type: Option<Type>,
    current_local_symbols: Vec<Symbol>,
    loop_depth: usize,
    struct_defs: HashMap<String, StructDecl>,
    enum_defs: HashMap<String, EnumDecl>,
    alias_defs: HashMap<String, TypeAliasDecl>,
    /// The next name is wanted as a name, not as a function value.
    plain_name: bool,
    /// Generic classes and functions, and the standard ones nobody used yet.
    templates: generics::Templates,
    /// Parameters of functions that have default values, `...` or names.
    signatures: HashMap<String, Vec<agilang_ast::Parameter>>,
    externs: Vec<agilang_ir::HirExtern>,
    /// Types that `fn_keeps` was asked about.
    keeps: Vec<FunctionType>,
    /// Functions inside the function being checked, and how `try` leaves it.
    nested: closures::Nested,
}

impl Analyser {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        let mut global_scope = SymbolTable::new();
        // Register http global symbol.
        global_scope
            .insert(Symbol {
                name: "http".to_string(),
                kind: SymbolKind::Local,
                ty: Type::Unknown,
                span: Span::default(),
                mutable: false,
            })
            .ok();
        global_scope
            .insert(Symbol {
                name: "Native".to_string(),
                kind: SymbolKind::Local,
                ty: Type::Unknown,
                span: Span::default(),
                mutable: false,
            })
            .ok();

        let worker = Type::Function(FunctionType {
            params: vec![Type::I64],
            ret: Box::new(Type::I64),
        });
        // Register builtins.
        for (name, params, ret) in [
            ("print", vec![Type::Unknown], Type::Void),
            ("abs", vec![Type::F64], Type::F64),
            ("sign", vec![Type::F64], Type::F64),
            ("sqrt", vec![Type::F64], Type::F64),
            ("cbrt", vec![Type::F64], Type::F64),
            ("exp", vec![Type::F64], Type::F64),
            ("exp2", vec![Type::F64], Type::F64),
            ("ln", vec![Type::F64], Type::F64),
            ("log2", vec![Type::F64], Type::F64),
            ("log10", vec![Type::F64], Type::F64),
            ("sin", vec![Type::F64], Type::F64),
            ("cos", vec![Type::F64], Type::F64),
            ("tan", vec![Type::F64], Type::F64),
            ("asin", vec![Type::F64], Type::F64),
            ("acos", vec![Type::F64], Type::F64),
            ("atan", vec![Type::F64], Type::F64),
            ("floor", vec![Type::F64], Type::F64),
            ("ceil", vec![Type::F64], Type::F64),
            ("round", vec![Type::F64], Type::F64),
            ("trunc", vec![Type::F64], Type::F64),
            ("fract", vec![Type::F64], Type::F64),
            ("is_nan", vec![Type::F64], Type::Bool),
            ("is_finite", vec![Type::F64], Type::Bool),
            ("is_infinite", vec![Type::F64], Type::Bool),
            ("min", vec![Type::F64, Type::F64], Type::F64),
            ("max", vec![Type::F64, Type::F64], Type::F64),
            ("clamp", vec![Type::F64, Type::F64, Type::F64], Type::F64),
            ("pow", vec![Type::F64, Type::F64], Type::F64),
            ("hypot", vec![Type::F64, Type::F64], Type::F64),
            ("log", vec![Type::F64, Type::F64], Type::F64),
            ("atan2", vec![Type::F64, Type::F64], Type::F64),
            ("sum", vec![Type::F64], Type::F64),
            ("product", vec![Type::F64], Type::F64),
            ("mean", vec![Type::F64], Type::F64),
            ("variance", vec![Type::F64], Type::F64),
            ("stddev", vec![Type::F64], Type::F64),
            ("median", vec![Type::F64], Type::F64),
            ("mode", vec![Type::F64], Type::F64),
            ("percentile", vec![Type::F64, Type::F64], Type::F64),
            ("quantile", vec![Type::F64, Type::F64], Type::F64),
            (
                "append",
                vec![Type::List(Box::new(Type::F64)), Type::F64],
                Type::Void,
            ),
            ("len", vec![Type::List(Box::new(Type::Unknown))], Type::I64),
            (
                "gpu_matmul",
                vec![
                    Type::List(Box::new(Type::F64)),
                    Type::List(Box::new(Type::F64)),
                    Type::I64,
                    Type::I64,
                    Type::I64,
                    Type::I64,
                ],
                Type::List(Box::new(Type::F64)),
            ),
            ("get", vec![Type::Unknown, Type::String], Type::String),
            (
                "post",
                vec![Type::Unknown, Type::String, Type::String],
                Type::String,
            ),
            ("request", vec![Type::Unknown, Type::Unknown], Type::String),
            ("get_json", vec![Type::Unknown, Type::String], Type::String),
            (
                "post_json",
                vec![Type::Unknown, Type::String, Type::String],
                Type::String,
            ),
            ("json_encode", vec![Type::Unknown], Type::String),
            ("json_decode", vec![Type::String], Type::Unknown),
            ("to_i64", vec![Type::F64], Type::I64),
            ("to_f64", vec![Type::I64], Type::F64),
            ("str_len_bytes", vec![Type::String], Type::I64),
            (
                "str_bytes",
                vec![Type::String],
                Type::List(Box::new(Type::F64)),
            ),
            (
                "str_from_bytes",
                vec![Type::List(Box::new(Type::F64))],
                Type::String,
            ),
            ("arg_count", vec![], Type::I64),
            ("arg", vec![Type::I64], Type::String),
            ("stdin_eof", vec![], Type::Bool),
            ("read_line", vec![], Type::String),
            ("monotonic_ns", vec![], Type::I64),
            ("sys_memory", vec![Type::I64], Type::I64),
            ("cpu_count", vec![], Type::I64),
            (
                "vec_dot",
                vec![pointer_to(Type::F64), pointer_to(Type::F64), Type::I64],
                Type::F64,
            ),
            (
                "vec_dot32",
                vec![pointer_to(Type::F32), pointer_to(Type::F32), Type::I64],
                Type::F64,
            ),
            // y, x, distance of the rows of x, factors, 1 or 4 rows, count
            (
                "vec_add",
                vec![
                    pointer_to(Type::F64),
                    pointer_to(Type::F64),
                    Type::I64,
                    pointer_to(Type::F64),
                    Type::I64,
                    Type::I64,
                ],
                Type::Void,
            ),
            // The same as vec_add, under a name programs rarely define themselves.
            (
                "vec_axpy",
                vec![
                    pointer_to(Type::F64),
                    pointer_to(Type::F64),
                    Type::I64,
                    pointer_to(Type::F64),
                    Type::I64,
                    Type::I64,
                ],
                Type::Void,
            ),
            (
                "vec_add32",
                vec![
                    pointer_to(Type::F32),
                    pointer_to(Type::F32),
                    Type::I64,
                    pointer_to(Type::F32),
                    Type::I64,
                    Type::I64,
                ],
                Type::Void,
            ),
            ("sleep_ms", vec![Type::I64], Type::Void),
            ("sleep_ms_checked", vec![Type::I64], Type::I64),
            ("file_cache_configure", vec![Type::I64], Type::I64),
            ("file_cache_clear", vec![], Type::Void),
            ("file_cache_hits", vec![], Type::I64),
            ("file_cache_bytes", vec![], Type::I64),
            ("file_exists", vec![Type::String], Type::Bool),
            ("file_size", vec![Type::String], Type::I64),
            ("http_download", vec![Type::String, Type::String], Type::I64),
            (
                "file_read_bytes_at",
                vec![Type::String, Type::I64, Type::I64],
                Type::List(Box::new(Type::F64)),
            ),
            (
                "list_new",
                vec![Type::I64, Type::F64],
                Type::List(Box::new(Type::F64)),
            ),
            ("arena_read_u8", vec![Type::I64], Type::I64),
            ("arena_write_u8", vec![Type::I64, Type::I64], Type::Bool),
            ("net_listen", vec![Type::String, Type::I64], Type::I64),
            ("net_port", vec![Type::I64], Type::I64),
            ("net_accept", vec![Type::I64], Type::I64),
            ("net_connect", vec![Type::String, Type::I64], Type::I64),
            ("net_timeout_ms", vec![Type::I64, Type::I64], Type::I64),
            ("net_status", vec![Type::I64], Type::I64),
            (
                "net_wait",
                vec![Type::List(Box::new(Type::F64)), Type::I64],
                Type::I64,
            ),
            (
                "net_wait_many",
                vec![
                    Type::List(Box::new(Type::F64)),
                    Type::List(Box::new(Type::F64)),
                    Type::I64,
                ],
                Type::I64,
            ),
            ("net_recv", vec![Type::I64, Type::I64], Type::String),
            ("net_lookup", vec![Type::String], Type::String),
            (
                "net_read",
                vec![Type::I64, any_pointer(), Type::I64],
                Type::I64,
            ),
            (
                "net_write",
                vec![Type::I64, any_pointer(), Type::I64],
                Type::I64,
            ),
            ("random_fill", vec![any_pointer(), Type::I64], Type::Void),
            ("net_send", vec![Type::I64, Type::String], Type::I64),
            ("net_close", vec![Type::I64], Type::I64),
            ("file_rename", vec![Type::String, Type::String], Type::I64),
            (
                "file_write_bytes",
                vec![Type::String, Type::List(Box::new(Type::F64))],
                Type::I64,
            ),
            (
                "file_append_bytes",
                vec![Type::String, Type::List(Box::new(Type::F64))],
                Type::I64,
            ),
            (
                "file_read_bytes",
                vec![Type::String],
                Type::List(Box::new(Type::F64)),
            ),
            (
                "file_read_f32le",
                vec![Type::String, Type::I64, Type::I64],
                Type::List(Box::new(Type::F64)),
            ),
            ("task_spawn", vec![worker.clone(), Type::I64], Type::I64),
            ("hw_in8", vec![Type::I64], Type::I64),
            ("hw_in16", vec![Type::I64], Type::I64),
            ("hw_in32", vec![Type::I64], Type::I64),
            ("hw_out8", vec![Type::I64, Type::I64], Type::Void),
            ("hw_out16", vec![Type::I64, Type::I64], Type::Void),
            ("hw_out32", vec![Type::I64, Type::I64], Type::Void),
            ("hw_read8", vec![Type::VirtAddr], Type::I64),
            ("hw_read16", vec![Type::VirtAddr], Type::I64),
            ("hw_read32", vec![Type::VirtAddr], Type::I64),
            ("hw_read64", vec![Type::VirtAddr], Type::I64),
            ("hw_write8", vec![Type::VirtAddr, Type::I64], Type::Void),
            ("hw_write16", vec![Type::VirtAddr, Type::I64], Type::Void),
            ("hw_write32", vec![Type::VirtAddr, Type::I64], Type::Void),
            ("hw_write64", vec![Type::VirtAddr, Type::I64], Type::Void),
            ("hw_move32", vec![Type::I64, Type::I64], Type::Void),
            ("hw_move64", vec![Type::I64, Type::I64], Type::Void),
            ("hw_irq_save", vec![], Type::I64),
            ("hw_irq_restore", vec![Type::I64], Type::Void),
            ("hw_wait", vec![], Type::Void),
            ("hw_stop", vec![], Type::Void),
            ("hw_yield", vec![], Type::Void),
            ("hw_read_cr2", vec![], Type::VirtAddr),
            ("hw_write_cr3", vec![Type::PhysAddr], Type::Void),
            ("hw_invlpg", vec![Type::I64], Type::Void),
            ("hw_fn_addr", vec![worker], Type::I64),
            ("hw_str_addr", vec![Type::String], Type::VirtAddr),
            ("task_join", vec![Type::I64], Type::I64),
            ("chan_new", vec![Type::I64, Type::I64], Type::I64),
            (
                "chan_try_send",
                vec![Type::I64, Type::List(Box::new(Type::F64))],
                Type::Bool,
            ),
            (
                "chan_try_recv",
                vec![Type::I64, Type::List(Box::new(Type::F64))],
                Type::Bool,
            ),
            ("chan_close", vec![Type::I64], Type::Bool),
            ("atomic_load", vec![Type::I64], Type::I64),
            ("atomic_add", vec![Type::I64, Type::I64], Type::I64),
            ("atomic_store", vec![Type::I64, Type::I64], Type::I64),
            (
                "ad_variable",
                vec![
                    Type::List(Box::new(Type::F64)),
                    Type::List(Box::new(Type::F64)),
                    Type::I64,
                ],
                Type::I64,
            ),
            ("ad_mean_last", vec![Type::I64], Type::I64),
            ("ad_layer_norm", vec![Type::I64], Type::I64),
            ("ad_rms_norm", vec![Type::I64], Type::I64),
            (
                "ad_causal_attention",
                vec![Type::I64, Type::I64, Type::I64],
                Type::I64,
            ),
            ("ad_embedding", vec![Type::I64, Type::I64], Type::I64),
            ("ad_add", vec![Type::I64, Type::I64], Type::I64),
            ("ad_sub", vec![Type::I64, Type::I64], Type::I64),
            ("ad_mul", vec![Type::I64, Type::I64], Type::I64),
            ("ad_matmul", vec![Type::I64, Type::I64], Type::I64),
            ("ad_relu", vec![Type::I64], Type::I64),
            ("ad_mean", vec![Type::I64], Type::I64),
            ("ad_transpose", vec![Type::I64], Type::I64),
            ("ad_softmax", vec![Type::I64, Type::I64], Type::I64),
            ("ad_log_softmax", vec![Type::I64, Type::I64], Type::I64),
            ("ad_sigmoid", vec![Type::I64], Type::I64),
            ("ad_tanh", vec![Type::I64], Type::I64),
            ("ad_silu", vec![Type::I64], Type::I64),
            ("ad_gelu_tanh", vec![Type::I64], Type::I64),
            ("ad_exp", vec![Type::I64], Type::I64),
            ("ad_log", vec![Type::I64], Type::I64),
            ("ad_reciprocal", vec![Type::I64], Type::I64),
            ("ad_rsqrt", vec![Type::I64], Type::I64),
            (
                "ad_linear",
                vec![Type::I64, Type::I64, Type::I64],
                Type::I64,
            ),
            (
                "ad_cross_entropy",
                vec![Type::I64, Type::List(Box::new(Type::F64))],
                Type::I64,
            ),
            (
                "ad_read",
                vec![Type::I64, Type::List(Box::new(Type::F64))],
                Type::I64,
            ),
            (
                "ad_grad",
                vec![Type::I64, Type::List(Box::new(Type::F64))],
                Type::I64,
            ),
            ("ad_backward", vec![Type::I64], Type::I64),
            ("ad_zero_grad", vec![], Type::I64),
            ("ad_matmul_backend", vec![Type::I64], Type::I64),
            ("ad_cuda_count", vec![], Type::I64),
            ("ad_nvidia_count", vec![], Type::I64),
            ("ad_matmul_mode", vec![], Type::I64),
            (
                "ad_gpu_linear",
                vec![
                    Type::List(Box::new(Type::F64)),
                    Type::List(Box::new(Type::F64)),
                    Type::List(Box::new(Type::F64)),
                    Type::I64,
                ],
                Type::I64,
            ),
            (
                "ad_gpu_step",
                vec![Type::I64, Type::F64, Type::F64],
                Type::I64,
            ),
            (
                "ad_gpu_weights",
                vec![Type::I64, Type::List(Box::new(Type::F64))],
                Type::I64,
            ),
            (
                "ad_loader",
                vec![Type::I64, Type::I64, Type::I64, Type::I64],
                Type::I64,
            ),
            (
                "ad_next",
                vec![Type::I64, Type::List(Box::new(Type::F64))],
                Type::I64,
            ),
            ("ad_rewind", vec![Type::I64, Type::I64], Type::I64),
            (
                "ad_gather",
                vec![
                    Type::List(Box::new(Type::F64)),
                    Type::List(Box::new(Type::F64)),
                    Type::I64,
                    Type::List(Box::new(Type::F64)),
                ],
                Type::I64,
            ),
            ("ad_mse", vec![Type::I64, Type::I64], Type::I64),
            ("ad_div", vec![Type::I64, Type::I64], Type::I64),
            (
                "ad_dropout",
                vec![Type::I64, Type::F64, Type::I64, Type::I64],
                Type::I64,
            ),
            (
                "ad_state_save",
                vec![Type::I64, Type::List(Box::new(Type::F64))],
                Type::I64,
            ),
            (
                "ad_state_load",
                vec![Type::I64, Type::List(Box::new(Type::F64))],
                Type::I64,
            ),
            ("ad_unsqueeze", vec![Type::I64, Type::I64], Type::I64),
            ("ad_squeeze", vec![Type::I64, Type::I64], Type::I64),
            (
                "ad_repeat_interleave",
                vec![Type::I64, Type::I64, Type::I64],
                Type::I64,
            ),
            ("ad_cat", vec![Type::I64, Type::I64, Type::I64], Type::I64),
            ("ad_stack", vec![Type::I64, Type::I64, Type::I64], Type::I64),
            ("ad_gqa", vec![Type::I64, Type::I64, Type::I64], Type::I64),
            (
                "ad_permute",
                vec![Type::I64, Type::List(Box::new(Type::F64))],
                Type::I64,
            ),
            (
                "ad_reshape",
                vec![Type::I64, Type::List(Box::new(Type::F64))],
                Type::I64,
            ),
            (
                "ad_expand",
                vec![Type::I64, Type::List(Box::new(Type::F64))],
                Type::I64,
            ),
            (
                "ad_narrow",
                vec![Type::I64, Type::I64, Type::I64, Type::I64],
                Type::I64,
            ),
            ("ad_reset", vec![], Type::I64),
            ("ad_adamw", vec![Type::I64], Type::I64),
            ("ad_release", vec![Type::I64], Type::I64),
            (
                "ad_step",
                vec![
                    Type::I64,
                    Type::I64,
                    Type::List(Box::new(Type::F64)),
                    Type::F64,
                    Type::F64,
                ],
                Type::I64,
            ),
            (
                "tensor_softmax",
                vec![
                    Type::List(Box::new(Type::F64)),
                    Type::I64,
                    Type::List(Box::new(Type::F64)),
                ],
                Type::Bool,
            ),
            (
                "tensor_log_softmax",
                vec![
                    Type::List(Box::new(Type::F64)),
                    Type::I64,
                    Type::List(Box::new(Type::F64)),
                ],
                Type::Bool,
            ),
            (
                "tensor_cross_entropy",
                vec![
                    Type::List(Box::new(Type::F64)),
                    Type::List(Box::new(Type::F64)),
                    Type::I64,
                    Type::List(Box::new(Type::F64)),
                ],
                Type::F64,
            ),
            (
                "tensor_pack",
                vec![Type::List(Box::new(Type::F64)), Type::I64],
                Type::I64,
            ),
            ("tensor_bytes", vec![Type::I64], Type::I64),
            ("tensor_get", vec![Type::I64, Type::I64], Type::F64),
            (
                "tensor_matvec",
                vec![
                    Type::I64,
                    Type::List(Box::new(Type::F64)),
                    Type::List(Box::new(Type::F64)),
                ],
                Type::Bool,
            ),
            ("tensor_release", vec![Type::I64], Type::Bool),
            ("gpu_tensor_new", vec![Type::I64], gpu_tensor()),
            (
                "gpu_tensor_write",
                vec![
                    gpu_tensor(),
                    Type::I64,
                    Type::List(Box::new(Type::F64)),
                    Type::I64,
                    Type::I64,
                ],
                Type::I64,
            ),
            (
                "gpu_tensor_read",
                vec![gpu_tensor(), Type::I64, Type::I64],
                Type::List(Box::new(Type::F64)),
            ),
            (
                "gpu_tensor_matmul",
                vec![
                    gpu_tensor(),
                    Type::I64,
                    gpu_tensor(),
                    Type::I64,
                    gpu_tensor(),
                    Type::I64,
                    Type::I64,
                    Type::I64,
                    Type::I64,
                    Type::I64,
                ],
                Type::I64,
            ),
            ("gpu_tensor_release", vec![gpu_tensor()], Type::I64),
            ("gpu_tensor_count", vec![], Type::I64),
            ("gpu_tensor_status", vec![], Type::I64),
            (
                "gpu_tensor_write_strided",
                vec![
                    gpu_tensor(),
                    Type::I64,
                    Type::List(Box::new(Type::F64)),
                    Type::I64,
                    Type::I64,
                    Type::I64,
                ],
                Type::I64,
            ),
            (
                "gpu_tensor_read_into",
                vec![
                    gpu_tensor(),
                    Type::I64,
                    Type::I64,
                    Type::List(Box::new(Type::F64)),
                    Type::I64,
                ],
                Type::I64,
            ),
            (
                "gpu_tensor_fill",
                vec![gpu_tensor(), Type::I64, Type::I64, Type::F64],
                Type::I64,
            ),
            (
                "gpu_tensor_axpy",
                vec![
                    gpu_tensor(),
                    Type::I64,
                    gpu_tensor(),
                    Type::I64,
                    Type::I64,
                    Type::F64,
                ],
                Type::I64,
            ),
            (
                "gpu_tensor_adamw",
                vec![
                    gpu_tensor(),
                    gpu_tensor(),
                    gpu_tensor(),
                    gpu_tensor(),
                    Type::I64,
                    Type::I64,
                    Type::I64,
                    Type::F64,
                    Type::F64,
                    Type::F64,
                    Type::F64,
                    Type::F64,
                ],
                Type::I64,
            ),
            (
                "gpu_tensor_kernel",
                vec![
                    Type::I64,
                    Type::List(Box::new(gpu_tensor())),
                    Type::List(Box::new(Type::F64)),
                ],
                Type::I64,
            ),
            (
                "audio_open_input",
                vec![Type::I64, Type::I64, Type::I64],
                Type::I64,
            ),
            (
                "audio_open_output",
                vec![Type::I64, Type::I64, Type::I64],
                Type::I64,
            ),
            (
                "audio_read_frames",
                vec![Type::I64, Type::List(Box::new(Type::F64))],
                Type::I64,
            ),
            (
                "audio_read_nonblocking",
                vec![Type::I64, Type::List(Box::new(Type::F64))],
                Type::I64,
            ),
            (
                "audio_wait_frames",
                vec![Type::I64, Type::List(Box::new(Type::F64)), Type::I64],
                Type::I64,
            ),
            (
                "audio_write_frames",
                vec![Type::I64, Type::List(Box::new(Type::F64))],
                Type::I64,
            ),
            ("audio_position", vec![Type::I64], Type::I64),
            ("audio_stop", vec![Type::I64], Type::I64),
            ("audio_close", vec![Type::I64], Type::I64),
            ("voice_storage_available", vec![], Type::Bool),
            (
                "voice_seal",
                vec![Type::String, Type::List(Box::new(Type::F64))],
                Type::List(Box::new(Type::F64)),
            ),
            (
                "voice_unseal",
                vec![Type::String, Type::List(Box::new(Type::F64))],
                Type::List(Box::new(Type::F64)),
            ),
            ("env", vec![Type::String, Type::String], Type::String),
            ("env_int", vec![Type::String, Type::I64], Type::I64),
            ("mem_alloc", vec![Type::I64], any_pointer()),
            ("mem_resize", vec![any_pointer(), Type::I64], any_pointer()),
            ("mem_free", vec![any_pointer()], Type::Void),
            (
                "mem_copy",
                vec![any_pointer(), any_pointer(), Type::I64],
                Type::Void,
            ),
            (
                "mem_fill",
                vec![any_pointer(), Type::I64, Type::I64],
                Type::Void,
            ),
            (
                "co_new",
                vec![Type::Function(FunctionType {
                    params: vec![],
                    ret: Box::new(Type::I64),
                })],
                Type::I64,
            ),
            (
                "co_part",
                vec![Type::Function(FunctionType {
                    params: vec![],
                    ret: Box::new(Type::I64),
                })],
                Type::I64,
            ),
            ("co_resume", vec![Type::I64], Type::Bool),
            ("co_yield", vec![], Type::Void),
            ("co_current", vec![], Type::I64),
            ("co_adopt", vec![Type::I64], Type::Void),
            ("co_drop", vec![Type::I64], Type::Void),
            ("text_at", vec![any_pointer()], Type::String),
            ("text_span", vec![any_pointer(), Type::I64], Type::String),
            ("text_copy", vec![Type::String], Type::String),
            ("mem_stats", vec![Type::I64], Type::I64),
            ("mem_trim", vec![], Type::I64),
            ("region_begin", vec![], Type::I64),
            ("region_switch", vec![Type::I64], Type::I64),
            ("region_free", vec![Type::I64, Type::I64], Type::Void),
            ("load_le64", vec![any_pointer(), Type::I64], Type::I64),
            ("float_bits", vec![Type::F64], Type::I64),
            ("bits_float", vec![Type::I64], Type::F64),
            ("unix_time_ns", vec![], Type::I64),
            ("process_exit", vec![Type::I64], Type::Void),
            ("file_remove", vec![Type::String], Type::I64),
            ("stream_standard", vec![Type::I64], Type::I64),
            ("stream_open", vec![Type::String, Type::I64], Type::I64),
            (
                "stream_read",
                vec![Type::I64, any_pointer(), Type::I64],
                Type::I64,
            ),
            (
                "stream_write",
                vec![Type::I64, any_pointer(), Type::I64],
                Type::I64,
            ),
            (
                "stream_seek",
                vec![Type::I64, Type::I64, Type::I64],
                Type::I64,
            ),
            ("stream_close", vec![Type::I64], Type::I64),
            ("stream_sync", vec![Type::I64], Type::I64),
            ("throw", vec![Type::Unknown], Type::Void),
        ] {
            global_scope
                .insert(Symbol {
                    name: name.to_string(),
                    kind: SymbolKind::Builtin,
                    ty: Type::Function(FunctionType {
                        params,
                        ret: Box::new(ret),
                    }),
                    span: Span::default(),
                    mutable: false,
                })
                .ok();
        }

        Self {
            scopes: vec![global_scope],
            errors: vec![],
            current_return_type: None,
            current_local_symbols: vec![],
            loop_depth: 0,
            struct_defs: HashMap::new(),
            enum_defs: HashMap::new(),
            alias_defs: HashMap::new(),
            plain_name: false,
            templates: Default::default(),
            signatures: HashMap::new(),
            externs: vec![],
            keeps: vec![],
            nested: Default::default(),
        }
    }

    pub fn analyse(
        mut self,
        program: &Program,
    ) -> Result<(HirProgram, Vec<SymbolTable>), Vec<Diagnostic>> {
        let program = &self.take_templates(program);
        for struct_decl in &program.structs {
            if let Some(existing) = self
                .struct_defs
                .insert(struct_decl.name.clone(), struct_decl.clone())
            {
                self.errors.push(
                    Diagnostic::error(
                        "E1002",
                        format!("duplicate symbol `{}`", struct_decl.name),
                        struct_decl.span,
                    )
                    .with_hint(format!(
                        "first declared at span {}..{}",
                        existing.span.start, existing.span.end
                    )),
                );
            }
        }

        for enum_decl in &program.enums {
            if let Some(existing) = self
                .enum_defs
                .insert(enum_decl.name.clone(), enum_decl.clone())
            {
                self.errors.push(
                    Diagnostic::error(
                        "E1002",
                        format!("duplicate symbol `{}`", enum_decl.name),
                        enum_decl.span,
                    )
                    .with_hint(format!(
                        "first declared at span {}..{}",
                        existing.span.start, existing.span.end
                    )),
                );
            }
        }

        for alias_decl in &program.aliases {
            if let Some(existing) = self
                .alias_defs
                .insert(alias_decl.name.clone(), alias_decl.clone())
            {
                self.errors.push(
                    Diagnostic::error(
                        "E1002",
                        format!("duplicate symbol `{}`", alias_decl.name),
                        alias_decl.span,
                    )
                    .with_hint(format!(
                        "first declared at span {}..{}",
                        existing.span.start, existing.span.end
                    )),
                );
            }
        }

        let mut hir_globals = vec![];
        let mut started: Vec<Stmt> = vec![];
        for global in &program.globals {
            // Anything but a constant is made when `main` starts.
            if let Stmt::Let {
                name, value, span, ..
            } = global
            {
                if generics::made_at_start(value) {
                    started.push(Stmt::Assign {
                        target: Expr::Identifier(name.clone(), *span),
                        value: value.clone(),
                        span: *span,
                    });
                }
            }
            if let Some(global) = self.analyse_global(global) {
                hir_globals.push(global);
            }
        }

        for wanted in &program.externs {
            self.declare_extern(wanted);
        }

        // First pass: declare all functions in global scope
        for func in &program.functions {
            self.signatures
                .insert(func.name.clone(), func.params.clone());
            let mut param_types = vec![];
            for param in &func.params {
                let ty = match &param.ty {
                    Some(tr) => self.resolve_known_type_name(&tr.name),
                    None => Type::Unknown,
                };
                param_types.push(ty);
            }
            let ret_type = match &func.return_type {
                Some(tr) => self.resolve_known_type_name(&tr.name),
                None => Type::Void,
            };

            let symbol = Symbol {
                name: func.name.clone(),
                kind: SymbolKind::Function,
                ty: Type::Function(FunctionType {
                    params: param_types,
                    ret: Box::new(ret_type),
                }),
                span: func.span,
                mutable: false,
            };

            if let Err(existing) = self.scopes[0].insert(symbol.clone()) {
                if existing.kind == SymbolKind::Builtin {
                    self.scopes[0].symbols.insert(func.name.clone(), symbol);
                    continue;
                }
                self.errors.push(
                    Diagnostic::error(
                        "E1002",
                        format!("duplicate symbol `{}`", func.name),
                        func.span,
                    )
                    .with_hint(format!(
                        "first declared at span {}..{}",
                        existing.span.start, existing.span.end
                    )),
                );
            }
        }

        let mut hir_functions = vec![];
        let mut hir_structs = vec![];
        let mut hir_enums = vec![];
        let mut hir_aliases = vec![];
        for struct_decl in &program.structs {
            if let Some(hir_struct) = self.analyse_struct(struct_decl) {
                hir_structs.push(hir_struct);
            }
        }
        for enum_decl in &program.enums {
            if let Some(hir_enum) = self.analyse_enum(enum_decl) {
                hir_enums.push(hir_enum);
            }
        }
        for alias_decl in &program.aliases {
            if let Some(hir_alias) = self.analyse_alias(alias_decl) {
                hir_aliases.push(hir_alias);
            }
        }
        // Second pass: analyse function bodies
        for func in &program.functions {
            let starts = func.name == "main" && !started.is_empty();
            let whole = starts.then(|| {
                let mut main = func.clone();
                main.body.splice(0..0, started.iter().cloned());
                main
            });
            if let Some(hir_func) = self.analyse_function(whole.as_ref().unwrap_or(func)) {
                hir_functions.push(hir_func);
            }
            hir_functions.append(&mut self.nested.finished);
        }
        // Then what they use of generic and standard code.
        while let Some(func) = self.templates.wanted.pop() {
            let reported = self.errors.len();
            if let Some(hir_func) = self.analyse_function(&func) {
                hir_functions.push(hir_func);
            }
            // The first problem says enough about code the user did not write.
            self.errors.truncate(reported + 1);
            if let Some(error) = self.errors.get_mut(reported) {
                error.message = format!("{} (needed by `{}`)", error.message, func.name);
            }
            hir_functions.append(&mut self.nested.finished);
        }
        let mut done = 0;
        while done < self.templates.made.len() {
            let name = self.templates.made[done].clone();
            let decl = self.struct_defs[&name].clone();
            hir_structs.extend(self.analyse_struct(&decl));
            done += 1;
        }
        for name in std::mem::take(&mut self.templates.made_enums) {
            let decl = self.enum_defs[&name].clone();
            hir_enums.extend(self.analyse_enum(&decl));
        }
        hir_globals.append(&mut self.templates.made_globals);

        // Moves and releases of handles (AGMEM-016I-01/02/03).
        if self.errors.is_empty() {
            let errors = self.check_ownership(program);
            self.errors.extend(errors);
        }

        if self.errors.is_empty() {
            let mut program = HirProgram {
                structs: hir_structs,
                enums: hir_enums,
                aliases: hir_aliases,
                globals: hir_globals,
                externs: self.externs,
                functions: hir_functions,
            };
            let span = Span::default();
            for (number, ty) in self.keeps.iter().enumerate() {
                let keeps = HirExpr::Bool(program.values_keep(ty), Type::Bool, span);
                program.functions.push(HirFunction {
                    name: format!("agi_keeps_{number}"),
                    params: vec![],
                    return_type: Type::Bool,
                    body: vec![HirStmt::Return {
                        value: Some(keeps),
                        span,
                    }],
                    local_symbols: vec![],
                    span,
                });
            }
            // Region memory must not outlive its region (AGMEM-012).
            let region_errors = program.region_errors();
            if !region_errors.is_empty() {
                return Err(region_errors
                    .into_iter()
                    .map(|(message, span)| {
                        Diagnostic::error("E2301", message, span)
                            .with_hint("see \"Regions\" in docs/NATIVE_BACKEND.md")
                    })
                    .collect());
            }
            Ok((program, self.scopes))
        } else {
            // An inherited method is checked once for each class that has it.
            let mut errors: Vec<Diagnostic> = vec![];
            for error in self.errors {
                if !errors.contains(&error) {
                    errors.push(error);
                }
            }
            Err(errors)
        }
    }

    fn enter_scope(&mut self) {
        self.scopes.push(SymbolTable::new());
        self.nested.names.push(HashMap::new());
    }

    fn exit_scope(&mut self) -> SymbolTable {
        self.nested.names.pop();
        self.scopes.pop().expect("empty scope stack")
    }

    fn declare(&mut self, symbol: Symbol) {
        self.name_uniquely(&symbol.name);
        let current = self.scopes.last_mut().expect("empty scope stack");
        if let Err(existing) = current.insert(symbol.clone()) {
            self.errors.push(
                Diagnostic::error(
                    "E1002",
                    format!("duplicate symbol `{}`", symbol.name),
                    symbol.span,
                )
                .with_hint(format!(
                    "first declared at span {}..{}",
                    existing.span.start, existing.span.end
                )),
            );
        }
    }

    /// `http.get` and the like, where `std.http` is part of the program.
    fn web_function(&mut self, object: &Expr, member: &str) -> Option<String> {
        if !matches!(object, Expr::Identifier(name, _) if name == "http") {
            return None;
        }
        let symbol = self.lookup("http")?;
        if symbol.ty != Type::Unknown || symbol.span != Span::default() {
            return None;
        }
        let own = match member {
            "get" | "get_json" => "web_get",
            "post" => "web_post",
            "post_json" => "web_post_json",
            "request" => "web_request",
            _ => return None,
        };
        self.available(own)?;
        Some(own.to_string())
    }

    fn check_ownership(&self, program: &Program) -> Vec<Diagnostic> {
        use ownership::Kind;
        let aliases: HashMap<String, String> = self
            .alias_defs
            .iter()
            .map(|(n, a)| (n.clone(), a.target.name.clone()))
            .collect();
        let structs: std::collections::HashSet<String> = self.struct_defs.keys().cloned().collect();
        let classify = move |name: &str| -> Kind {
            let mut name = name.trim().to_string();
            for _ in 0..16 {
                if let Some(inner) = name.strip_prefix("borrowed_mut<") {
                    let inner = inner.strip_suffix('>').unwrap_or(inner);
                    return if matches!(Type::from_str(inner), Type::Handle(_))
                        || aliases
                            .get(inner)
                            .is_some_and(|a| matches!(Type::from_str(a), Type::Handle(_)))
                    {
                        Kind::Mut
                    } else {
                        Kind::Other
                    };
                }
                if let Some(inner) = name.strip_prefix("borrowed<") {
                    let inner = inner.strip_suffix('>').unwrap_or(inner);
                    return if matches!(Type::from_str(inner), Type::Handle(_))
                        || aliases
                            .get(inner)
                            .is_some_and(|a| matches!(Type::from_str(a), Type::Handle(_)))
                    {
                        Kind::Shared
                    } else {
                        Kind::Other
                    };
                }
                match Type::from_str(&name) {
                    Type::Handle(_) => return Kind::Handle,
                    Type::List(inner) if matches!(inner.as_ref(), Type::Handle(_)) => {
                        return Kind::List
                    }
                    _ => {}
                }
                if structs.contains(&name) {
                    return Kind::Struct(name);
                }
                match aliases.get(&name) {
                    Some(next) => name = next.trim().to_string(),
                    None => return Kind::Other,
                }
            }
            Kind::Other
        };
        let mut signatures: HashMap<String, ownership::Signature> = HashMap::new();
        if let Some(globals) = self.scopes.first() {
            for (name, symbol) in &globals.symbols {
                if let Type::Function(ft) = &symbol.ty {
                    // Builtins only borrow what they are given.
                    let returns = match ft.ret.as_ref() {
                        Type::Handle(_) => Kind::Handle,
                        _ => Kind::Other,
                    };
                    signatures.insert(
                        name.clone(),
                        ownership::Signature {
                            params: Vec::new(),
                            returns,
                            changes: ownership::builtin_changes(name),
                        },
                    );
                }
            }
        }
        for function in &program.functions {
            signatures.insert(
                function.name.clone(),
                ownership::Signature {
                    params: function
                        .params
                        .iter()
                        .map(|p| {
                            let kind = p.ty.as_ref().map_or(Kind::Other, |t| classify(&t.name));
                            (p.name.clone(), kind)
                        })
                        .collect(),
                    returns: function
                        .return_type
                        .as_ref()
                        .map_or(Kind::Other, |t| classify(&t.name)),
                    changes: Vec::new(),
                },
            );
        }
        ownership::check(program, &signatures, &classify)
    }

    fn lookup(&self, name: &str) -> Option<&Symbol> {
        for scope in self.scopes.iter().rev() {
            if let Some(sym) = scope.get(name) {
                return Some(sym);
            }
        }
        None
    }

    fn resolve_type_ref(&mut self, tr: &TypeRef) -> Type {
        let ty = self.resolve_known_type_name(&tr.name);
        if ty != Type::Unknown
            || (is_framework_type_name(&tr.name) && self.templates.params_of(&tr.name).is_none())
        {
            ty
        } else if let Some(params) = self.templates.params_of(&tr.name) {
            self.errors.push(Diagnostic::error(
                "E1004",
                format!("`{0}` needs its types: `{0}<{params}>`", tr.name),
                tr.span,
            ));
            Type::Error
        } else {
            self.errors.push(Diagnostic::error(
                "E1004",
                format!("unknown type `{}`", tr.name),
                tr.span,
            ));
            Type::Error
        }
    }

    fn resolve_known_type_name(&mut self, name: &str) -> Type {
        self.resolve_known_type_name_inner(name, &mut Vec::new())
    }

    fn resolve_known_type_name_inner(&mut self, name: &str, trail: &mut Vec<String>) -> Type {
        if let Some(ty) = self.instance_named(name, trail) {
            return ty;
        }
        // A borrow is the value it borrows: the ownership check tells them
        // apart (ownership.rs).
        for wrapper in ["borrowed_mut<", "borrowed<"] {
            if let Some(inner) = name.strip_prefix(wrapper).and_then(|n| n.strip_suffix('>')) {
                return self.resolve_known_type_name_inner(inner, trail);
            }
        }
        if let Some(inner) = name.strip_prefix("ptr<").and_then(|n| n.strip_suffix('>')) {
            return match self.resolve_known_type_name_inner(inner, trail) {
                Type::Unknown => Type::Unknown,
                inner => Type::Pointer(Box::new(inner)),
            };
        }
        if let Some((params, ret)) = split_function_type(name) {
            let ret = self.resolve_known_type_name_inner(ret, trail);
            let params: Vec<Type> = params
                .into_iter()
                .map(|p| self.resolve_known_type_name_inner(p, trail))
                .collect();
            if ret == Type::Unknown || params.contains(&Type::Unknown) {
                return Type::Unknown;
            }
            return Type::Function(FunctionType {
                params,
                ret: Box::new(ret),
            });
        }
        let ty = Type::from_str(name);
        if ty != Type::Unknown {
            return ty;
        } else if self.struct_defs.contains_key(name) {
            return Type::Struct(name.to_string());
        } else if self.enum_defs.contains_key(name) {
            return Type::Enum(name.to_string());
        }

        if let Some(alias_decl) = self.alias_defs.get(name).cloned() {
            if trail.iter().any(|segment| segment == name) {
                return Type::Error;
            }
            trail.push(name.to_string());
            let resolved = self.resolve_known_type_name_inner(&alias_decl.target.name, trail);
            trail.pop();
            return resolved;
        }

        // Framework type names and unknown names both resolve to `Unknown`;
        // framework types are bound by the framework runtime, not natively.
        Type::Unknown
    }

    fn validate_alias_target(
        &mut self,
        alias_decl: &TypeAliasDecl,
        trail: &mut Vec<String>,
    ) -> Type {
        if trail.iter().any(|segment| segment == &alias_decl.name) {
            self.errors.push(Diagnostic::error(
                "E2210",
                format!("cyclic type alias `{}`", alias_decl.name),
                alias_decl.span,
            ));
            return Type::Error;
        }

        trail.push(alias_decl.name.clone());
        let target_name = alias_decl.target.name.clone();
        let resolved = if let Some(next_alias) = self.alias_defs.get(&target_name).cloned() {
            self.validate_alias_target(&next_alias, trail)
        } else {
            let resolved = self.resolve_known_type_name(&alias_decl.target.name);
            if resolved == Type::Unknown {
                self.errors.push(Diagnostic::error(
                    "E1004",
                    format!("unknown type `{}`", alias_decl.target.name),
                    alias_decl.target.span,
                ));
                Type::Error
            } else {
                resolved
            }
        };
        trail.pop();
        resolved
    }

    fn analyse_alias(&mut self, alias_decl: &TypeAliasDecl) -> Option<HirTypeAlias> {
        let target = self.validate_alias_target(alias_decl, &mut Vec::new());
        Some(HirTypeAlias {
            name: alias_decl.name.clone(),
            target,
            span: alias_decl.span,
        })
    }

    fn analyse_struct(&mut self, struct_decl: &StructDecl) -> Option<HirStruct> {
        let mut fields = vec![];
        let mut field_names = HashMap::new();
        for field in &struct_decl.fields {
            if let Some(existing_span) = field_names.insert(field.name.clone(), field.span) {
                self.errors.push(
                    Diagnostic::error(
                        "E1002",
                        format!(
                            "duplicate field `{}` in struct `{}`",
                            field.name, struct_decl.name
                        ),
                        field.span,
                    )
                    .with_hint(format!(
                        "first declared at span {}..{}",
                        existing_span.start, existing_span.end
                    )),
                );
                continue;
            }
            fields.push(HirStructField {
                name: field.name.clone(),
                ty: self.resolve_type_ref(&field.ty),
                count: field.count,
                span: field.span,
            });
        }
        Some(HirStruct {
            name: struct_decl.name.clone(),
            fields,
            union: struct_decl.kind == StructKind::Union,
            span: struct_decl.span,
        })
    }

    fn analyse_enum(&mut self, enum_decl: &EnumDecl) -> Option<HirEnum> {
        let mut variants = vec![];
        let mut variant_names = HashMap::new();
        for variant in &enum_decl.variants {
            if let Some(existing_span) = variant_names.insert(variant.name.clone(), variant.span) {
                self.errors.push(
                    Diagnostic::error(
                        "E1002",
                        format!(
                            "duplicate variant `{}` in enum `{}`",
                            variant.name, enum_decl.name
                        ),
                        variant.span,
                    )
                    .with_hint(format!(
                        "first declared at span {}..{}",
                        existing_span.start, existing_span.end
                    )),
                );
                continue;
            }
            variants.push(HirEnumVariant {
                name: variant.name.clone(),
                span: variant.span,
            });
        }
        Some(HirEnum {
            name: enum_decl.name.clone(),
            variants,
            span: enum_decl.span,
        })
    }

    fn analyse_function(&mut self, func: &Function) -> Option<HirFunction> {
        self.nested
            .begin(&func.name, closures::has_nested(&func.body));
        self.enter_scope();
        self.current_local_symbols = vec![];

        let mut hir_params = vec![];
        let mut param_types = vec![];
        for param in &func.params {
            let ty = match &param.ty {
                Some(tr) => self.resolve_type_ref(tr),
                None => Type::Unknown,
            };

            self.declare(Symbol {
                name: param.name.clone(),
                kind: SymbolKind::Parameter,
                ty: ty.clone(),
                span: param.span,
                mutable: true,
            });

            hir_params.push(HirParameter {
                name: self.hir_name(&param.name),
                ty: ty.clone(),
                span: param.span,
            });
            param_types.push(ty);
        }

        let ret_type = match &func.return_type {
            Some(tr) => self.resolve_type_ref(tr),
            None => Type::Void,
        };

        self.current_return_type = Some(ret_type.clone());

        let mut hir_body = vec![];
        for stmt in &func.body {
            hir_body.extend(self.analyse_lines(stmt));
        }

        // Return analysis: check that a non-void function returns on all control flows
        if ret_type != Type::Void && ret_type != Type::Error && !self.block_returns(&hir_body) {
            self.errors.push(Diagnostic::error(
                "E2008",
                format!(
                    "missing return statement in function returning `{}`",
                    ret_type
                ),
                func.span,
            ));
        }

        self.exit_scope();
        self.current_return_type = None;
        let local_syms = std::mem::take(&mut self.current_local_symbols);

        Some(self.lift_nested(HirFunction {
            name: func.name.clone(),
            params: hir_params,
            return_type: ret_type,
            body: hir_body,
            local_symbols: local_syms,
            span: func.span,
        }))
    }

    fn block_returns(&self, body: &[HirStmt]) -> bool {
        body.iter().any(|stmt| self.stmt_returns(stmt))
    }

    fn stmt_returns(&self, stmt: &HirStmt) -> bool {
        match stmt {
            HirStmt::Return { .. } => true,
            HirStmt::Expr(HirExpr::Call { callee, .. }) => {
                matches!(callee.as_ref(), HirExpr::Identifier(name, _, _) if name == "@throw")
            }
            HirStmt::If {
                condition: HirExpr::Bool(true, _, _),
                then_body,
                ..
            } => self.block_returns(then_body),
            HirStmt::If {
                then_body,
                else_body,
                ..
            } => {
                !else_body.is_empty()
                    && self.block_returns(then_body)
                    && self.block_returns(else_body)
            }
            HirStmt::Match {
                arms, exhaustive, ..
            } => *exhaustive && arms.iter().all(|arm| self.block_returns(&arm.body)),
            // Nothing follows a loop that never ends.
            HirStmt::While {
                condition: HirExpr::Bool(true, _, _),
                body,
                ..
            } => !breaks(body),
            _ => false,
        }
    }

    fn analyse_stmt(&mut self, stmt: &Stmt) -> Option<HirStmt> {
        match stmt {
            Stmt::Let {
                name,
                ty: type_ref,
                value,
                mutable,
                span,
            } => {
                let declared_ty = match type_ref {
                    Some(tr) => self.resolve_type_ref(tr),
                    None => self.guessed_list(value).unwrap_or(Type::Unknown),
                };

                let val_expr = if declared_ty != Type::Unknown {
                    self.analyse_expr(value, Some(&declared_ty))?
                } else {
                    self.analyse_expr(value, None)?
                };

                let final_ty = if declared_ty != Type::Unknown {
                    match &declared_ty {
                        // A bare `array` declaration keeps the element type
                        // inferred from its initializer.
                        Type::List(inner) if inner.as_ref() == &Type::Unknown => {
                            match val_expr.ty() {
                                Type::List(inferred) => Type::List(inferred.clone()),
                                _ => declared_ty.clone(),
                            }
                        }
                        _ => declared_ty.clone(),
                    }
                } else {
                    val_expr.ty().clone()
                };

                if final_ty != Type::Unknown && !final_ty.is_compatible(val_expr.ty()) {
                    self.errors.push(Diagnostic::error(
                        "E2001",
                        format!(
                            "type mismatch: expected `{}`, found `{}`",
                            final_ty,
                            val_expr.ty()
                        ),
                        value.span(),
                    ));
                }

                let local_sym = Symbol {
                    name: name.clone(),
                    kind: if *mutable {
                        SymbolKind::Local
                    } else {
                        SymbolKind::Constant
                    },
                    ty: final_ty.clone(),
                    span: *span,
                    mutable: *mutable,
                };

                self.declare(local_sym.clone());
                self.current_local_symbols.push(local_sym);

                Some(HirStmt::Let {
                    name: self.hir_name(name),
                    ty: final_ty,
                    value: val_expr,
                    mutable: *mutable,
                    span: *span,
                })
            }
            Stmt::Assign {
                target,
                value,
                span,
            } => {
                if let Some(put) = self.put_into(target, value, *span) {
                    return put;
                }
                let target_expr = self.analyse_expr(target, None)?;
                let expected_ty = target_expr.ty().clone();
                let value_expr = self.analyse_expr(value, Some(&expected_ty))?;

                if expected_ty != Type::Unknown && !expected_ty.is_compatible(value_expr.ty()) {
                    self.errors.push(Diagnostic::error(
                        "E2001",
                        format!(
                            "type mismatch: expected `{}`, found `{}`",
                            expected_ty,
                            value_expr.ty()
                        ),
                        value.span(),
                    ));
                }

                // A handle goes only where it stays a whole number of its
                // kind: not into floating-point storage such as the
                // elements of an `array` (AGMEM-016I).
                if matches!(value_expr.ty(), Type::Handle(_))
                    && matches!(
                        target_expr,
                        HirExpr::Index { .. } | HirExpr::MemberAccess { .. }
                    )
                    && !(expected_ty.is_integer()
                        && !matches!(expected_ty, Type::PhysAddr | Type::VirtAddr | Type::UIntPtr))
                {
                    self.errors.push(Diagnostic::error(
                        "E2036",
                        format!(
                            "`{}` cannot be stored in `{}` storage; keep it in a `{}` field, variable or list",
                            value_expr.ty(),
                            expected_ty,
                            value_expr.ty()
                        ),
                        value.span(),
                    ));
                }

                if self.is_array_field(&target_expr) {
                    self.errors.push(Diagnostic::error(
                        "E2011",
                        "assign to the elements of the array, not to the array",
                        target.span(),
                    ));
                }

                match &target_expr {
                    HirExpr::Identifier(name, _, target_span) => {
                        if let Some(sym) = self.lookup_hir(name) {
                            // Its own first value comes from here too.
                            if !sym.mutable && sym.span != *target_span {
                                self.errors.push(Diagnostic::error(
                                    "E2010",
                                    format!("cannot assign to immutable symbol `{}`", name),
                                    *target_span,
                                ));
                            }
                        }
                    }
                    HirExpr::Index { object, .. } => {
                        if let HirExpr::Identifier(name, _, target_span) = object.as_ref() {
                            if let Some(sym) = self.lookup_hir(name) {
                                if !sym.mutable {
                                    self.errors.push(Diagnostic::error(
                                        "E2010",
                                        format!(
                                            "cannot assign through immutable list symbol `{}`",
                                            name
                                        ),
                                        *target_span,
                                    ));
                                }
                            }
                        }
                    }
                    HirExpr::MemberAccess {
                        object,
                        member,
                        span,
                        ..
                    } => {
                        if let HirExpr::Identifier(name, _, target_span) = object.as_ref() {
                            if let Some(sym) = self.lookup_hir(name) {
                                if !sym.mutable {
                                    self.errors.push(Diagnostic::error(
                                        "E2010",
                                        format!(
                                            "cannot assign through immutable struct symbol `{}.{}`",
                                            name, member
                                        ),
                                        *target_span,
                                    ));
                                }
                            }
                        } else if !is_place(object) {
                            self.errors.push(Diagnostic::error(
                                "E2011",
                                "invalid assignment target",
                                *span,
                            ));
                        }
                    }
                    _ => {
                        self.errors.push(Diagnostic::error(
                            "E2011",
                            "invalid assignment target",
                            target.span(),
                        ));
                    }
                }

                Some(HirStmt::Assign {
                    target: target_expr,
                    value: value_expr,
                    span: *span,
                })
            }
            Stmt::Return { value, span } => {
                let hir_val = match value {
                    Some(expr) => {
                        let ret_ty = self.current_return_type.clone();
                        let val_expr = self.analyse_expr(expr, ret_ty.as_ref())?;
                        if let Some(expected_ty) = &self.current_return_type {
                            if expected_ty == &Type::Void {
                                self.errors.push(Diagnostic::error(
                                    "E2005",
                                    "extraneous return value in void function",
                                    expr.span(),
                                ));
                            } else if !expected_ty.is_compatible(val_expr.ty()) {
                                self.errors.push(Diagnostic::error(
                                    "E2006",
                                    format!(
                                        "type mismatch: expected return type `{}`, found `{}`",
                                        expected_ty,
                                        val_expr.ty()
                                    ),
                                    expr.span(),
                                ));
                            }
                        }
                        Some(val_expr)
                    }
                    None => {
                        if let Some(expected_ty) = &self.current_return_type {
                            if expected_ty != &Type::Void && expected_ty != &Type::Error {
                                self.errors.push(Diagnostic::error(
                                    "E2004",
                                    format!(
                                        "missing return value in function expecting `{}`",
                                        expected_ty
                                    ),
                                    *span,
                                ));
                            }
                        }
                        None
                    }
                };
                if self.nested.try_block.is_some() {
                    return Some(self.leave_try_with(hir_val, *span));
                }
                Some(HirStmt::Return {
                    value: hir_val,
                    span: *span,
                })
            }
            Stmt::Break { span } => {
                if self.loop_depth == 0 && self.nested.in_outer_loop() {
                    Some(self.leave_try(closures::BREAK, *span))
                } else if self.loop_depth == 0 {
                    self.errors.push(Diagnostic::error(
                        "E2011",
                        "`break` is only valid inside a loop",
                        *span,
                    ));
                    None
                } else {
                    Some(HirStmt::Break { span: *span })
                }
            }
            Stmt::Continue { span } => {
                if self.loop_depth == 0 && self.nested.in_outer_loop() {
                    Some(self.leave_try(closures::CONTINUE, *span))
                } else if self.loop_depth == 0 {
                    self.errors.push(Diagnostic::error(
                        "E2012",
                        "`continue` is only valid inside a loop",
                        *span,
                    ));
                    None
                } else {
                    Some(HirStmt::Continue { span: *span })
                }
            }
            Stmt::If {
                condition,
                then_body,
                else_body,
                span,
            } => {
                let hir_condition = self.analyse_expr(condition, None)?;
                self.enter_scope();
                let mut hir_then = vec![];
                for stmt in then_body {
                    hir_then.extend(self.analyse_lines(stmt));
                }
                self.exit_scope();

                self.enter_scope();
                let mut hir_else = vec![];
                for stmt in else_body {
                    hir_else.extend(self.analyse_lines(stmt));
                }
                self.exit_scope();

                Some(HirStmt::If {
                    condition: hir_condition,
                    then_body: hir_then,
                    else_body: hir_else,
                    span: *span,
                })
            }
            Stmt::Match {
                subject,
                arms,
                span,
            } => {
                let hir_subject = self.analyse_expr(subject, None)?;
                let Type::Enum(subject_enum_name) = hir_subject.ty().clone() else {
                    self.errors.push(Diagnostic::error(
                        "E2201",
                        "match subject must be an enum, a number, text or bool",
                        subject.span(),
                    ));
                    return Some(HirStmt::Match {
                        subject: hir_subject,
                        arms: vec![],
                        exhaustive: false,
                        span: *span,
                    });
                };

                let mut seen_variants = HashMap::<String, Span>::new();
                let mut wildcard_seen = None::<Span>;
                let mut matched_variants = std::collections::HashSet::<String>::new();
                let mut hir_arms = vec![];

                for arm in arms {
                    let hir_pattern = match &arm.pattern {
                        MatchPattern::EnumVariant {
                            enum_name,
                            variant,
                            span: pattern_span,
                        } => {
                            if wildcard_seen.is_some() {
                                self.errors.push(Diagnostic::error(
                                    "E2206",
                                    "unreachable match arm",
                                    *pattern_span,
                                ));
                            }
                            if enum_name != &subject_enum_name {
                                self.errors.push(Diagnostic::error(
                                    "E2203",
                                    format!(
                                        "pattern belongs to enum `{}`, expected `{}`",
                                        enum_name, subject_enum_name
                                    ),
                                    *pattern_span,
                                ));
                            } else if let Some(enum_decl) = self.enum_defs.get(&subject_enum_name) {
                                if !enum_decl.variants.iter().any(|v| v.name == *variant) {
                                    self.errors.push(Diagnostic::error(
                                        "E2202",
                                        format!(
                                            "unknown enum variant `{}` for `{}`",
                                            variant, subject_enum_name
                                        ),
                                        *pattern_span,
                                    ));
                                }
                            }
                            let key = format!("{enum_name}.{variant}");
                            if let Some(existing_span) = seen_variants.insert(key, *pattern_span) {
                                self.errors.push(
                                    Diagnostic::error(
                                        "E2204",
                                        "duplicate match arm",
                                        *pattern_span,
                                    )
                                    .with_hint(format!(
                                        "first declared at span {}..{}",
                                        existing_span.start, existing_span.end
                                    )),
                                );
                            }
                            matched_variants.insert(variant.clone());
                            HirMatchPattern::EnumVariant {
                                enum_name: enum_name.clone(),
                                variant: variant.clone(),
                                span: *pattern_span,
                            }
                        }
                        MatchPattern::Data { .. }
                        | MatchPattern::Value(_)
                        | MatchPattern::Any(_) => continue, // see `match_lines`
                        MatchPattern::Wildcard { span: pattern_span } => {
                            if let Some(existing_span) = wildcard_seen {
                                self.errors.push(
                                    Diagnostic::error(
                                        "E2204",
                                        "duplicate match arm",
                                        *pattern_span,
                                    )
                                    .with_hint(format!(
                                        "first wildcard declared at span {}..{}",
                                        existing_span.start, existing_span.end
                                    )),
                                );
                            }
                            wildcard_seen = Some(*pattern_span);
                            HirMatchPattern::Wildcard {
                                span: *pattern_span,
                            }
                        }
                    };

                    self.enter_scope();
                    let mut hir_body = vec![];
                    for stmt in &arm.body {
                        hir_body.extend(self.analyse_lines(stmt));
                    }
                    self.exit_scope();

                    hir_arms.push(HirMatchArm {
                        pattern: hir_pattern,
                        body: hir_body,
                        span: arm.span,
                    });
                }

                let exhaustive = if wildcard_seen.is_some() {
                    true
                } else if let Some(enum_decl) = self.enum_defs.get(&subject_enum_name) {
                    let missing: Vec<String> = enum_decl
                        .variants
                        .iter()
                        .filter(|variant| !matched_variants.contains(&variant.name))
                        .map(|variant| variant.name.clone())
                        .collect();
                    if !missing.is_empty() {
                        self.errors.push(Diagnostic::error(
                            "E2205",
                            format!(
                                "non-exhaustive match for `{}`; missing {}",
                                subject_enum_name,
                                missing.join(", ")
                            ),
                            *span,
                        ));
                        false
                    } else {
                        true
                    }
                } else {
                    false
                };

                if let Some(wildcard_span) = wildcard_seen {
                    if let Some(last_arm) = hir_arms.last() {
                        if !matches!(last_arm.pattern, HirMatchPattern::Wildcard { .. }) {
                            self.errors.push(Diagnostic::error(
                                "E2207",
                                "wildcard arm must be last",
                                wildcard_span,
                            ));
                        }
                    }
                }

                Some(HirStmt::Match {
                    subject: hir_subject,
                    arms: hir_arms,
                    exhaustive,
                    span: *span,
                })
            }
            Stmt::While {
                condition,
                body,
                span,
            } => {
                let hir_condition = self.analyse_expr(condition, Some(&Type::Bool))?;
                self.loop_depth += 1;
                self.enter_scope();
                let mut hir_body = vec![];
                for stmt in body {
                    hir_body.extend(self.analyse_lines(stmt));
                }
                self.exit_scope();
                self.loop_depth -= 1;
                Some(HirStmt::While {
                    condition: hir_condition,
                    body: hir_body,
                    span: *span,
                })
            }
            Stmt::ForIn {
                key_name,
                value_name,
                iterable,
                body,
                span,
            } => {
                let hir_iterable = self.analyse_expr(iterable, None)?;
                let known = match hir_iterable.ty() {
                    Type::List(_) | Type::Error => true,
                    // Older programs leave out the types of parameters.
                    Type::Unknown => !matches!(&hir_iterable, HirExpr::Identifier(name, _, _)
                    if self.lookup_hir(name).is_some_and(|s| {
                        matches!(s.kind, SymbolKind::Local | SymbolKind::Constant)
                    })),
                    _ => false,
                };
                if !known {
                    let message = match hir_iterable.ty() {
                        Type::Unknown => "the type of this is not known; a dictionary needs one, as in `let ages: Map<string, i64> = {...}`".into(),
                        ty => format!("`for` cannot go through `{ty}`"),
                    };
                    self.errors
                        .push(Diagnostic::error("E2034", message, iterable.span()));
                    return None;
                }
                // `for x in xs` binds the element; `for i, x in xs` binds the
                // integer index and the element. Bare arrays hold f64 values.
                let element_ty = match hir_iterable.ty() {
                    Type::List(inner) if inner.as_ref() == &Type::Unknown => Type::F64,
                    Type::List(inner) => inner.as_ref().clone(),
                    _ => Type::Unknown,
                };
                let (key_ty, value_ty) = if value_name.is_some() {
                    let index_ty = if matches!(hir_iterable.ty(), Type::List(_)) {
                        Type::I64
                    } else {
                        Type::Unknown
                    };
                    (index_ty, element_ty)
                } else {
                    (element_ty, Type::Unknown)
                };
                self.loop_depth += 1;
                self.enter_scope();
                let key_sym = Symbol {
                    name: key_name.clone(),
                    kind: SymbolKind::Local,
                    ty: key_ty,
                    span: *span,
                    mutable: true,
                };
                self.declare(key_sym.clone());
                self.current_local_symbols.push(key_sym);
                if let Some(value_name) = value_name {
                    let value_sym = Symbol {
                        name: value_name.clone(),
                        kind: SymbolKind::Local,
                        ty: value_ty,
                        span: *span,
                        mutable: true,
                    };
                    self.declare(value_sym.clone());
                    self.current_local_symbols.push(value_sym);
                }
                let mut hir_body = vec![];
                for stmt in body {
                    hir_body.extend(self.analyse_lines(stmt));
                }
                let key_name = self.hir_name(key_name);
                let value_name = value_name.as_ref().map(|name| self.hir_name(name));
                self.exit_scope();
                self.loop_depth -= 1;
                Some(HirStmt::ForIn {
                    key_name,
                    value_name,
                    iterable: hir_iterable,
                    body: hir_body,
                    span: *span,
                })
            }
            // Taken apart by analyse_lines.
            Stmt::Try { .. } => None,
            Stmt::Expr(expr) => {
                let val_expr = self.analyse_expr(expr, None)?;
                Some(HirStmt::Expr(val_expr))
            }
        }
    }

    fn analyse_expr(&mut self, expr: &Expr, expected_ty: Option<&Type>) -> Option<HirExpr> {
        let hir = match self.fitted(expr, expected_ty) {
            Some(value) => value?,
            None => {
                let value = self.analyse_value(expr, expected_ty)?;
                self.fit(value, expected_ty)?
            }
        };
        // Text goes where C takes a `char *`.
        if let (Some(Type::Pointer(inner)), Type::String) = (expected_ty, hir.ty()) {
            if matches!(inner.as_ref(), Type::U8 | Type::I8 | Type::Unknown) {
                let ty = Type::Pointer(inner.clone());
                return Some(special("@ptr", vec![hir], ty, expr.span()));
            }
        }
        Some(hir)
    }

    fn analyse_value(&mut self, expr: &Expr, expected_ty: Option<&Type>) -> Option<HirExpr> {
        // Set only for the name in `name(...)` and for functions that builtins
        // take by name.
        let plain_name = std::mem::take(&mut self.plain_name);
        match expr {
            Expr::Lambda(function) => self.analyse_lambda(function, expected_ty),
            Expr::Named(name, value, span) => {
                self.errors.push(Diagnostic::error(
                    "E2028",
                    format!("`{name}` cannot be used here; this call takes its arguments in order"),
                    *span,
                ));
                self.analyse_expr(value, None)
            }
            Expr::Identifier(name, span) => match self.available(name) {
                Some(sym) if sym.kind == SymbolKind::Function && !plain_name => {
                    Some(self.function_value(name, sym.ty, *span))
                }
                Some(sym) => Some(HirExpr::Identifier(self.hir_name(name), sym.ty, *span)),
                None if name == "null" => {
                    let ty = Type::Pointer(Box::new(Type::Unknown));
                    Some(HirExpr::Integer(0, ty, *span))
                }
                None => {
                    if !name.contains('<') {
                        self.instance_named(name, &mut vec![]);
                    }
                    if self.struct_defs.contains_key(name) {
                        Some(HirExpr::Identifier(
                            name.clone(),
                            Type::Struct(name.clone()),
                            *span,
                        ))
                    } else if self.enum_defs.contains_key(name) {
                        Some(HirExpr::Identifier(
                            name.clone(),
                            Type::Enum(name.clone()),
                            *span,
                        ))
                    } else if name.chars().next().map(char::is_uppercase).unwrap_or(false) {
                        Some(HirExpr::Identifier(name.clone(), Type::Unknown, *span))
                    } else {
                        self.errors.push(Diagnostic::error(
                            "E1001",
                            format!("undefined symbol `{}`", name),
                            *span,
                        ));
                        Some(HirExpr::Identifier(name.clone(), Type::Error, *span))
                    }
                }
            },
            Expr::Integer(val, span) => {
                let ty = match expected_ty {
                    Some(t) if t.is_integer() => t.clone(),
                    _ => Type::I64,
                };
                self.check_literal_range(*val, &ty, *span);
                Some(HirExpr::Integer(*val, ty, *span))
            }
            Expr::Float(val, span) => {
                let ty = match expected_ty {
                    Some(t) if t.is_float() => t.clone(),
                    _ => Type::F64,
                };
                Some(HirExpr::Float(*val, ty, *span))
            }
            Expr::String(val, span) => Some(HirExpr::String(val.clone(), Type::String, *span)),
            Expr::Bool(val, span) => Some(HirExpr::Bool(*val, Type::Bool, *span)),
            Expr::ListLiteral(items, span) if self.is_instance_of(expected_ty, "List") => {
                self.list_object(items, expected_ty?, *span)
            }
            Expr::ObjectLiteral(items, span)
                if self.is_instance_of(expected_ty, "Map")
                    && !self.is_constructing(expected_ty) =>
            {
                self.map_object(items, expected_ty?, *span)
            }
            Expr::ListLiteral(items, span) => {
                let mut hir_items = vec![];
                let mut inferred: Option<Type> = None;
                for item in items {
                    let hir_item = self.analyse_expr(item, inferred.as_ref())?;
                    if let Some(existing) = &inferred {
                        if !existing.is_compatible(hir_item.ty()) {
                            self.errors.push(Diagnostic::error(
                                "E2001",
                                format!(
                                    "list literal element type mismatch: expected `{}`, found `{}`",
                                    existing,
                                    hir_item.ty()
                                ),
                                hir_item.span(),
                            ));
                        }
                    } else {
                        inferred = Some(hir_item.ty().clone());
                    }
                    hir_items.push(hir_item);
                }
                let elem_ty = inferred.unwrap_or(Type::Unknown);
                Some(HirExpr::ListLiteral(
                    hir_items,
                    Type::List(Box::new(elem_ty)),
                    *span,
                ))
            }
            Expr::ObjectLiteral(items, span) => {
                let mut hir_items = vec![];
                for (key, value) in items {
                    let expected_field_ty = match expected_ty {
                        Some(Type::Struct(struct_name)) => self.field_type(struct_name, key),
                        _ => None,
                    };
                    let hir_value = self.analyse_expr(value, expected_field_ty.as_ref())?;
                    hir_items.push((key.clone(), hir_value));
                }
                if let Some(Type::Struct(struct_name)) = expected_ty {
                    if let Some(struct_decl) = self.struct_defs.get(struct_name).cloned() {
                        let union = struct_decl.kind == StructKind::Union;
                        if union && hir_items.len() != 1 {
                            self.errors.push(Diagnostic::error(
                                "E2029",
                                format!("give one field of the union `{struct_name}`"),
                                *span,
                            ));
                        }
                        for field in &struct_decl.fields {
                            let given = hir_items.iter().any(|(name, _)| name == &field.name);
                            if field.count > 0 && given {
                                self.errors.push(Diagnostic::error(
                                    "E2029",
                                    format!(
                                        "the array `{}` starts with zeros; fill it afterwards",
                                        field.name
                                    ),
                                    *span,
                                ));
                            }
                            if !given && !union && field.count == 0 {
                                self.errors.push(Diagnostic::error(
                                    "E2013",
                                    format!(
                                        "missing field `{}` for struct `{}`",
                                        field.name, struct_name
                                    ),
                                    *span,
                                ));
                            }
                        }
                        for (name, value) in &hir_items {
                            match struct_decl.fields.iter().find(|field| field.name == *name) {
                                Some(field) => {
                                    let expected_field_ty =
                                        self.resolve_known_type_name(&field.ty.name);
                                    if !expected_field_ty.is_compatible(value.ty()) {
                                        self.errors.push(Diagnostic::error(
                                            "E2001",
                                            format!(
                                                "type mismatch for field `{}`: expected `{}`, found `{}`",
                                                name,
                                                expected_field_ty,
                                                value.ty()
                                            ),
                                            value.span(),
                                        ));
                                    }
                                }
                                None => {
                                    self.errors.push(Diagnostic::error(
                                        "E2014",
                                        format!(
                                            "unknown field `{}` for struct `{}`",
                                            name, struct_name
                                        ),
                                        value.span(),
                                    ));
                                }
                            }
                        }
                    }
                    Some(HirExpr::ObjectLiteral(
                        hir_items,
                        Type::Struct(struct_name.clone()),
                        *span,
                    ))
                } else {
                    Some(HirExpr::ObjectLiteral(hir_items, Type::Unknown, *span))
                }
            }
            Expr::MemberAccess {
                object,
                member,
                span,
            } => {
                if let Some(value) = self.static_member(object, member, None, expected_ty, *span) {
                    return value;
                }
                let guess = self.guessed_list(object);
                let hir_object = through_pointer(self.analyse_expr(object, guess.as_ref())?);
                if let Type::Enum(enum_name) = hir_object.ty() {
                    if let Some(enum_decl) = self.enum_defs.get(enum_name) {
                        if enum_decl
                            .variants
                            .iter()
                            .any(|variant| variant.name == *member)
                        {
                            return Some(HirExpr::EnumVariant {
                                enum_name: enum_name.clone(),
                                variant: member.clone(),
                                ty: Type::Enum(enum_name.clone()),
                                span: *span,
                            });
                        }
                        self.errors.push(Diagnostic::error(
                            "E2106",
                            format!("unknown variant `{}` for enum `{}`", member, enum_name),
                            *span,
                        ));
                        return Some(HirExpr::EnumVariant {
                            enum_name: enum_name.clone(),
                            variant: member.clone(),
                            ty: Type::Error,
                            span: *span,
                        });
                    }
                    return Some(HirExpr::EnumVariant {
                        enum_name: enum_name.clone(),
                        variant: member.clone(),
                        ty: Type::Error,
                        span: *span,
                    });
                }
                let result_ty = match hir_object.ty() {
                    Type::Struct(struct_name) => {
                        if self.struct_defs.contains_key(struct_name) {
                            if let Some(ty) = self.field_type(struct_name, member) {
                                ty
                            } else {
                                self.errors.push(Diagnostic::error(
                                    "E2014",
                                    format!(
                                        "unknown field `{}` for struct `{}`",
                                        member, struct_name
                                    ),
                                    *span,
                                ));
                                Type::Error
                            }
                        } else {
                            Type::Error
                        }
                    }
                    Type::Error => Type::Error,
                    _ => Type::Unknown,
                };
                Some(HirExpr::MemberAccess {
                    object: Box::new(hir_object),
                    member: member.clone(),
                    ty: result_ty,
                    span: *span,
                })
            }
            Expr::Index {
                object,
                index,
                span,
            } => {
                let guess = self.guessed_list(object);
                let hir_object = self.analyse_expr(object, guess.as_ref())?;
                if let Type::Struct(class) = hir_object.ty().clone() {
                    if let Some(element) = self.element_of(&hir_object, &class, index, *span) {
                        return element;
                    }
                }
                if hir_object.ty() == &Type::String {
                    let at = std::slice::from_ref(index.as_ref());
                    return self.text_method(&hir_object, "at", at, *span)?;
                }
                let hir_index = self.analyse_expr(index, Some(&Type::I64))?;

                if !hir_index.ty().is_integer()
                    && hir_index.ty() != &Type::Error
                    && hir_index.ty() != &Type::Unknown
                {
                    self.errors.push(Diagnostic::error(
                        "E2001",
                        format!("list index must be integer, found `{}`", hir_index.ty()),
                        hir_index.span(),
                    ));
                }

                let result_ty = match hir_object.ty() {
                    Type::List(inner) => (*inner.clone()).clone(),
                    Type::Pointer(inner) if inner.as_ref() != &Type::Unknown => {
                        inner.as_ref().clone()
                    }
                    Type::Pointer(_) => {
                        self.errors.push(Diagnostic::error(
                            "E2019",
                            "`ptr` has no element type; store it in a `ptr<T>` variable first",
                            hir_object.span(),
                        ));
                        Type::Error
                    }
                    Type::Unknown => Type::Unknown,
                    Type::Error => Type::Error,
                    other => {
                        self.errors.push(Diagnostic::error(
                            "E2001",
                            format!("cannot index non-list value of type `{}`", other),
                            hir_object.span(),
                        ));
                        Type::Error
                    }
                };

                Some(HirExpr::Index {
                    object: Box::new(hir_object),
                    index: Box::new(hir_index),
                    ty: result_ty,
                    span: *span,
                })
            }
            Expr::Call { callee, args, span } => {
                if let Expr::MemberAccess { object, member, .. } = callee.as_ref() {
                    if let Some(own) = self.web_function(object, member) {
                        let call = Expr::Call {
                            callee: Box::new(Expr::Identifier(own, *span)),
                            args: args.clone(),
                            span: *span,
                        };
                        return self.analyse_expr(&call, expected_ty);
                    }
                    let args = Some(args.as_slice());
                    if let Some(value) =
                        self.static_member(object, member, args, expected_ty, *span)
                    {
                        return value;
                    }
                }
                // `C(...)` creates an object of a class.
                if let Expr::Identifier(name, name_span) = callee.as_ref() {
                    if name.starts_with('@') {
                        return self.short_form(name, args, expected_ty, *span);
                    }
                    if self.lookup(name).is_none() {
                        if let Some(call) = self.generic_call(name, args, expected_ty, *span) {
                            return call;
                        }
                    }
                    let constructor = format!("{name}__new");
                    if self.lookup(name).is_none() && self.available(&constructor).is_some() {
                        let callee = Box::new(Expr::Identifier(constructor, *name_span));
                        let call = Expr::Call {
                            callee,
                            args: args.clone(),
                            span: *span,
                        };
                        return self.analyse_expr(&call, expected_ty);
                    }
                }
                // Method-call desugaring support: `obj.method(x)` -> `method(obj, x)`.
                if let Expr::MemberAccess { object, member, .. } = callee.as_ref() {
                    let guess = self.guessed_list(object);
                    let hir_object = through_pointer(self.analyse_expr(object, guess.as_ref())?);
                    if hir_object.ty() == &Type::String {
                        if let Some(call) = self.text_method(&hir_object, member, args, *span) {
                            return call;
                        }
                    }
                    if let Type::Struct(class) = hir_object.ty() {
                        let class = class.clone();
                        // A field that holds a function.
                        let field = self.field_type(&class, member);
                        if let Some(ty @ Type::Function(_)) = field {
                            let function = HirExpr::MemberAccess {
                                object: Box::new(hir_object),
                                member: member.clone(),
                                ty,
                                span: *span,
                            };
                            return self.analyse_pointer_call(function, args, *span);
                        }
                        let method = format!("{class}__{member}");
                        if let Some(Type::Function(ft)) = self.available(&method).map(|s| s.ty) {
                            return self.analyse_method_call(hir_object, method, ft, args, *span);
                        }
                        if self.templates.is_generic(&method) {
                            return self.generic_method(hir_object, &method, args, *span);
                        }
                        if member == "to_string" && args.is_empty() {
                            return self.text_of(hir_object, *span);
                        }
                        if self.available(&format!("{class}__new")).is_some()
                            && self.lookup(member).is_none()
                        {
                            self.errors.push(Diagnostic::error(
                                "E2015",
                                format!("class `{class}` has no method `{member}`"),
                                *span,
                            ));
                            return Some(HirExpr::Identifier("<error>".into(), Type::Error, *span));
                        }
                    }
                    let mut hir_args = vec![hir_object];
                    for arg in args {
                        if let Some(hir_arg) = self.analyse_expr(arg, None) {
                            hir_args.push(hir_arg);
                        }
                    }

                    let (ret_ty, callee_ty) = match self.lookup(member) {
                        Some(Symbol {
                            ty: Type::Function(ft),
                            ..
                        }) => (ft.ret.as_ref().clone(), Type::Function(ft.clone())),
                        _ => match member.as_str() {
                            "to_string" => (
                                Type::String,
                                Type::Function(FunctionType {
                                    params: vec![Type::Unknown],
                                    ret: Box::new(Type::String),
                                }),
                            ),
                            "starts_with" => (
                                Type::Bool,
                                Type::Function(FunctionType {
                                    params: vec![Type::Unknown, Type::String],
                                    ret: Box::new(Type::Bool),
                                }),
                            ),
                            "trim_start" | "trim_end" => (
                                Type::String,
                                Type::Function(FunctionType {
                                    params: vec![Type::Unknown, Type::String],
                                    ret: Box::new(Type::String),
                                }),
                            ),
                            "append" => (
                                Type::Void,
                                Type::Function(FunctionType {
                                    params: vec![Type::Unknown, Type::Unknown],
                                    ret: Box::new(Type::Void),
                                }),
                            ),
                            "get" | "get_json" => (
                                Type::String,
                                Type::Function(FunctionType {
                                    params: vec![Type::Unknown, Type::String],
                                    ret: Box::new(Type::String),
                                }),
                            ),
                            "post" | "post_json" => (
                                Type::String,
                                Type::Function(FunctionType {
                                    params: vec![Type::Unknown, Type::String, Type::String],
                                    ret: Box::new(Type::String),
                                }),
                            ),
                            "request" => (
                                Type::String,
                                Type::Function(FunctionType {
                                    params: vec![Type::Unknown, Type::Unknown],
                                    ret: Box::new(Type::String),
                                }),
                            ),
                            _ => (
                                Type::Unknown,
                                Type::Function(FunctionType {
                                    params: vec![Type::Unknown; hir_args.len()],
                                    ret: Box::new(Type::Unknown),
                                }),
                            ),
                        },
                    };

                    return Some(HirExpr::Call {
                        callee: Box::new(HirExpr::Identifier(member.clone(), callee_ty, *span)),
                        args: hir_args,
                        ty: ret_ty,
                        span: *span,
                    });
                }

                if let Expr::Identifier(name, _) = callee.as_ref() {
                    if self.lookup(name).is_none() {
                        if let Some(result) = self.compile_time_call(name, args, *span) {
                            return result;
                        }
                        if let Some(result) = self.analyse_pointer_builtin(name, args, *span) {
                            return result;
                        }
                        if matches!(name.as_str(), "printf" | "fprintf" | "format")
                            && self.lookup("std_format_whole").is_some()
                        {
                            return self.analyse_format(name, args, *span);
                        }
                        if matches!(name.as_str(), "scanf" | "fscanf" | "sscanf")
                            && self.lookup("std_scan_open").is_some()
                        {
                            return self.analyse_scan(name, args, *span);
                        }
                    }
                }
                if let (Expr::Identifier(name, _), [arg]) = (callee.as_ref(), args.as_slice()) {
                    let list = match name == "print" {
                        true => self.guessed_list(arg),
                        false => None,
                    };
                    if let Some(list) = list {
                        let value = self.analyse_expr(arg, Some(&list))?;
                        let text = self.text_of(value, *span)?;
                        return self.known_call(name, vec![text], *span);
                    }
                }
                if matches!(callee.as_ref(), Expr::Identifier(name, _) if name == "throw") {
                    if let [value] = args.as_slice() {
                        if let Some(throw) = self.analyse_throw(value, *span) {
                            return throw;
                        }
                    }
                }
                self.plain_name = matches!(callee.as_ref(), Expr::Identifier(..));
                let hir_callee = self.analyse_expr(callee, None)?;
                let mut args = args;
                let arranged = match &hir_callee {
                    HirExpr::Identifier(name, _, _) => self.arranged(name, 0, args, *span),
                    _ => None,
                };
                if let Some(arranged) = &arranged {
                    args = arranged;
                }
                if matches!(hir_callee.ty(), Type::Function(_)) {
                    let by_name = match &hir_callee {
                        HirExpr::Identifier(name, _, _) => {
                            self.lookup_hir(name).map_or(true, |s| {
                                matches!(s.kind, SymbolKind::Function | SymbolKind::Builtin)
                            })
                        }
                        _ => false,
                    };
                    if !by_name {
                        return self.analyse_pointer_call(hir_callee, args, *span);
                    }
                }
                let takes_name = matches!(&hir_callee, HirExpr::Identifier(name, _, _)
                    if matches!(name.as_str(), "task_spawn" | "hw_fn_addr"));
                let mut hir_args = vec![];

                if let HirExpr::Identifier(name, _, _) = &hir_callee {
                    if let Some(intrinsic_call) =
                        self.analyse_builtin_call(name, &hir_callee, args, *span)
                    {
                        return self.printable(intrinsic_call);
                    }
                }

                let callee_ty = hir_callee.ty().clone();
                match callee_ty {
                    Type::Function(ft) => {
                        if ft.params.len() != args.len() {
                            self.errors.push(Diagnostic::error(
                                "E2002",
                                format!(
                                    "argument count mismatch: function expects {} arguments, but {} were provided",
                                    ft.params.len(),
                                    args.len()
                                ),
                                *span,
                            ));
                            for arg in args {
                                if let Some(hir_arg) = self.analyse_expr(arg, None) {
                                    hir_args.push(hir_arg);
                                }
                            }
                        } else {
                            for (expected, arg) in ft.params.iter().zip(args.iter()) {
                                self.plain_name = takes_name && matches!(arg, Expr::Identifier(..));
                                if let Some(hir_arg) = self.analyse_expr(arg, Some(expected)) {
                                    let floating = matches!(
                                        &hir_callee,
                                        HirExpr::Identifier(n, _, _) if n == "to_f64" || n == "to_f32"
                                    );
                                    if floating && matches!(hir_arg.ty(), Type::Handle(_)) {
                                        // An f64 holds integers exactly only up to 2^53,
                                        // and the kind of the handle is lost (AGMEM-016I).
                                        self.errors.push(Diagnostic::error(
                                            "E2036",
                                            format!(
                                                "`{}` cannot become a floating-point number: it would lose its kind (and be exact only up to 2^53); keep it in a `{}` variable, field or list",
                                                hir_arg.ty(),
                                                hir_arg.ty()
                                            ),
                                            hir_arg.span(),
                                        ));
                                    }
                                    // Earlier programs list kernel tensors as f64
                                    // numbers; the runtime takes only whole
                                    // numbers up to 2^53 from them.
                                    let legacy_kernel = matches!(
                                        &hir_callee,
                                        HirExpr::Identifier(n, _, _) if n == "gpu_tensor_kernel"
                                    ) && matches!(hir_arg.ty(), Type::List(inner) if inner.is_float());
                                    if !legacy_kernel && !expected.is_compatible(hir_arg.ty()) {
                                        self.errors.push(Diagnostic::error(
                                            "E2003",
                                            format!(
                                                "argument type mismatch: expected `{}`, found `{}`",
                                                expected,
                                                hir_arg.ty()
                                            ),
                                            hir_arg.span(),
                                        ));
                                    }
                                    hir_args.push(hir_arg);
                                }
                            }
                        }
                        Some(HirExpr::Call {
                            callee: Box::new(hir_callee),
                            args: hir_args,
                            ty: *ft.ret,
                            span: *span,
                        })
                    }
                    Type::Error => {
                        for arg in args {
                            if let Some(hir_arg) = self.analyse_expr(arg, None) {
                                hir_args.push(hir_arg);
                            }
                        }
                        Some(HirExpr::Call {
                            callee: Box::new(hir_callee),
                            args: hir_args,
                            ty: Type::Error,
                            span: *span,
                        })
                    }
                    Type::Unknown if is_constructor_like_expr(callee.as_ref()) => {
                        for arg in args {
                            if let Some(hir_arg) = self.analyse_expr(arg, None) {
                                hir_args.push(hir_arg);
                            }
                        }
                        Some(HirExpr::Call {
                            callee: Box::new(hir_callee),
                            args: hir_args,
                            ty: Type::Unknown,
                            span: *span,
                        })
                    }
                    _ => {
                        self.errors.push(Diagnostic::error(
                            "E2009",
                            "cannot call non-function symbol",
                            callee.span(),
                        ));
                        for arg in args {
                            if let Some(hir_arg) = self.analyse_expr(arg, None) {
                                hir_args.push(hir_arg);
                            }
                        }
                        Some(HirExpr::Call {
                            callee: Box::new(hir_callee),
                            args: hir_args,
                            ty: Type::Error,
                            span: *span,
                        })
                    }
                }
            }
            Expr::Unary { op, operand, span } => {
                // Check `-128` as a whole: 128 alone does not fit an i8.
                let negated = match (op, operand.as_ref(), expected_ty) {
                    (agilang_ast::UnaryOp::Negate, Expr::Integer(value, at), Some(ty))
                        if ty.is_small_integer() =>
                    {
                        self.check_literal_range(-value, ty, *span);
                        Some(HirExpr::Integer(*value, ty.clone(), *at))
                    }
                    _ => None,
                };
                let expected_ty = match op {
                    agilang_ast::UnaryOp::AddressOf => None,
                    _ => expected_ty,
                };
                let hir_operand = match negated {
                    Some(literal) => literal,
                    None => self.analyse_expr(operand, expected_ty)?,
                };
                let operand_ty = hir_operand.ty().clone();
                match op {
                    agilang_ast::UnaryOp::AddressOf => Some(self.address_of(hir_operand, *span)),
                    // `-x` lowers to `0 - x` with a zero of the operand's type.
                    agilang_ast::UnaryOp::Negate => {
                        let zero = if operand_ty.is_float() {
                            HirExpr::Float(0.0, operand_ty.clone(), *span)
                        } else if operand_ty.is_integer() || operand_ty == Type::Unknown {
                            let ty = if operand_ty == Type::Unknown {
                                Type::I64
                            } else {
                                operand_ty.clone()
                            };
                            HirExpr::Integer(0, ty, *span)
                        } else {
                            self.errors.push(Diagnostic::error(
                                "E2001",
                                format!("type mismatch: cannot negate `{operand_ty}`"),
                                *span,
                            ));
                            return Some(HirExpr::Identifier("<error>".into(), Type::Error, *span));
                        };
                        Some(HirExpr::Binary {
                            left: Box::new(zero),
                            op: HirBinaryOp::Subtract,
                            right: Box::new(hir_operand),
                            ty: operand_ty,
                            span: *span,
                        })
                    }
                    // `~x` lowers to `x ^ -1`; C converts the -1 to all ones of x's type.
                    agilang_ast::UnaryOp::BitNot => {
                        if !operand_ty.is_integer() {
                            self.errors.push(Diagnostic::error(
                                "E2001",
                                format!(
                                    "type mismatch: `~` requires an integer, found `{operand_ty}`"
                                ),
                                *span,
                            ));
                            return Some(HirExpr::Identifier("<error>".into(), Type::Error, *span));
                        }
                        Some(HirExpr::Binary {
                            left: Box::new(hir_operand),
                            op: HirBinaryOp::BitXor,
                            right: Box::new(HirExpr::Integer(-1, operand_ty.clone(), *span)),
                            ty: operand_ty,
                            span: *span,
                        })
                    }
                    // `not x` lowers to `x == false`.
                    agilang_ast::UnaryOp::Not => {
                        if operand_ty != Type::Bool && operand_ty != Type::Unknown {
                            self.errors.push(Diagnostic::error(
                                "E2001",
                                format!(
                                    "type mismatch: `not` requires `bool`, found `{operand_ty}`"
                                ),
                                *span,
                            ));
                        }
                        Some(HirExpr::Binary {
                            left: Box::new(hir_operand),
                            op: HirBinaryOp::Equal,
                            right: Box::new(HirExpr::Bool(false, Type::Bool, *span)),
                            ty: Type::Bool,
                            span: *span,
                        })
                    }
                }
            }
            Expr::Binary {
                left,
                op,
                right,
                span,
            } => {
                if let Some(test) = self.null_test(left, *op, right, *span) {
                    return test;
                }
                // `"a" + b` is text, also where C text is wanted.
                let expected_ty = expected_ty.filter(|ty| !matches!(ty, Type::Pointer(_)));
                let literal = |e: &Expr| matches!(e, Expr::Integer(..) | Expr::Float(..));
                if literal(left) && !literal(right) {
                    // A number in front takes the type of what follows it.
                    let hir_right = self.analyse_expr(right, expected_ty)?;
                    let ty = hir_right.ty().clone();
                    let numeric = Some(&ty).filter(|ty| ty.is_numeric());
                    let hir_left = self.analyse_expr(left, numeric.or(expected_ty))?;
                    return self.combine(hir_left, *op, hir_right, *span);
                }
                let hir_left = self.analyse_expr(left, expected_ty)?;
                let distance = Type::I64;
                let expected_right_ty = if matches!(hir_left.ty(), Type::Pointer(_)) {
                    Some(&distance)
                } else if hir_left.ty() != &Type::Error {
                    Some(hir_left.ty())
                } else {
                    expected_ty
                };
                let hir_right = self.analyse_expr(right, expected_right_ty)?;

                self.combine(hir_left, *op, hir_right, *span)
            }
        }
    }

    fn combine(
        &mut self,
        hir_left: HirExpr,
        op: BinaryOp,
        hir_right: HirExpr,
        span: Span,
    ) -> Option<HirExpr> {
        // A handle names a resource: it may be compared, not computed with.
        if (matches!(hir_left.ty(), Type::Handle(_)) || matches!(hir_right.ty(), Type::Handle(_)))
            && !matches!(
                op,
                BinaryOp::Equal
                    | BinaryOp::NotEqual
                    | BinaryOp::Less
                    | BinaryOp::LessEqual
                    | BinaryOp::Greater
                    | BinaryOp::GreaterEqual
            )
        {
            let shown = if matches!(hir_left.ty(), Type::Handle(_)) {
                hir_left.ty().clone()
            } else {
                hir_right.ty().clone()
            };
            self.errors.push(Diagnostic::error(
                "E2035",
                format!("`{shown}` names a resource; it can be compared or passed on, not used in arithmetic"),
                span,
            ));
            return None;
        }
        if let Some(value) = self.pointer_arithmetic(&hir_left, op, &hir_right, span) {
            return Some(value);
        }
        if let Some(value) = address_arithmetic(&hir_left, op, &hir_right, span) {
            return Some(value);
        }
        if let Some(value) = self.object_operator(&hir_left, op, &hir_right, span) {
            return value;
        }
        let (hir_op, ret_ty) = match op {
            BinaryOp::Add => {
                let ty = if hir_left.ty() == &Type::String && hir_right.ty() == &Type::String {
                    Type::String
                } else if hir_left.ty() == &Type::Unknown || hir_right.ty() == &Type::Unknown {
                    Type::Unknown
                } else if hir_left.ty().is_numeric() && hir_right.ty().is_numeric() {
                    if hir_left.ty() == hir_right.ty() {
                        hir_left.ty().clone()
                    } else {
                        self.errors.push(Diagnostic::error(
                            "E2001",
                            format!(
                                "type mismatch: cannot add `{}` and `{}`",
                                hir_left.ty(),
                                hir_right.ty()
                            ),
                            span,
                        ));
                        Type::Error
                    }
                } else {
                    self.errors.push(Diagnostic::error(
                        "E2001",
                        format!(
                            "type mismatch: cannot add `{}` and `{}`",
                            hir_left.ty(),
                            hir_right.ty()
                        ),
                        span,
                    ));
                    Type::Error
                };
                (HirBinaryOp::Add, ty)
            }
            BinaryOp::Subtract => {
                let ty = if hir_left.ty() == &Type::Unknown || hir_right.ty() == &Type::Unknown {
                    Type::Unknown
                } else if hir_left.ty().is_numeric()
                    && hir_right.ty().is_numeric()
                    && hir_left.ty() == hir_right.ty()
                {
                    hir_left.ty().clone()
                } else {
                    self.errors.push(Diagnostic::error(
                        "E2001",
                        format!(
                            "type mismatch: cannot subtract `{}` and `{}`",
                            hir_left.ty(),
                            hir_right.ty()
                        ),
                        span,
                    ));
                    Type::Error
                };
                (HirBinaryOp::Subtract, ty)
            }
            BinaryOp::Multiply => {
                let ty = if hir_left.ty() == &Type::Unknown || hir_right.ty() == &Type::Unknown {
                    Type::Unknown
                } else if hir_left.ty().is_numeric()
                    && hir_right.ty().is_numeric()
                    && hir_left.ty() == hir_right.ty()
                {
                    hir_left.ty().clone()
                } else {
                    self.errors.push(Diagnostic::error(
                        "E2001",
                        format!(
                            "type mismatch: cannot multiply `{}` and `{}`",
                            hir_left.ty(),
                            hir_right.ty()
                        ),
                        span,
                    ));
                    Type::Error
                };
                (HirBinaryOp::Multiply, ty)
            }
            BinaryOp::BitAnd
            | BinaryOp::BitOr
            | BinaryOp::BitXor
            | BinaryOp::ShiftLeft
            | BinaryOp::ShiftRight => {
                let hop = match op {
                    BinaryOp::BitAnd => HirBinaryOp::BitAnd,
                    BinaryOp::BitOr => HirBinaryOp::BitOr,
                    BinaryOp::BitXor => HirBinaryOp::BitXor,
                    BinaryOp::ShiftLeft => HirBinaryOp::ShiftLeft,
                    _ => HirBinaryOp::ShiftRight,
                };
                let ty = if hir_left.ty().is_integer() && hir_left.ty() == hir_right.ty() {
                    hir_left.ty().clone()
                } else {
                    self.errors.push(Diagnostic::error(
                                "E2001",
                                format!(
                                    "bitwise operators require matching integer operands, found `{}` and `{}`",
                                    hir_left.ty(),
                                    hir_right.ty()
                                ),
                                span,
                            ));
                    Type::Error
                };
                (hop, ty)
            }
            BinaryOp::Remainder => {
                let ty = if hir_left.ty().is_integer() && hir_left.ty() == hir_right.ty() {
                    hir_left.ty().clone()
                } else {
                    self.errors.push(Diagnostic::error(
                        "E2001",
                        "remainder requires matching integer operands",
                        span,
                    ));
                    Type::Error
                };
                (HirBinaryOp::Remainder, ty)
            }
            BinaryOp::Divide => {
                let ty = if hir_left.ty() == &Type::Unknown || hir_right.ty() == &Type::Unknown {
                    Type::Unknown
                } else if hir_left.ty().is_numeric()
                    && hir_right.ty().is_numeric()
                    && hir_left.ty() == hir_right.ty()
                {
                    hir_left.ty().clone()
                } else {
                    self.errors.push(Diagnostic::error(
                        "E2001",
                        format!(
                            "type mismatch: cannot divide `{}` and `{}`",
                            hir_left.ty(),
                            hir_right.ty()
                        ),
                        span,
                    ));
                    Type::Error
                };
                (HirBinaryOp::Divide, ty)
            }
            BinaryOp::Equal | BinaryOp::NotEqual => {
                let ty = if hir_left.ty().is_compatible(hir_right.ty())
                    || hir_left.ty() == &Type::Unknown
                    || hir_right.ty() == &Type::Unknown
                {
                    Type::Bool
                } else {
                    self.errors.push(Diagnostic::error(
                        "E2001",
                        format!(
                            "type mismatch: cannot compare `{}` and `{}`",
                            hir_left.ty(),
                            hir_right.ty()
                        ),
                        span,
                    ));
                    Type::Error
                };
                (
                    if matches!(op, BinaryOp::Equal) {
                        HirBinaryOp::Equal
                    } else {
                        HirBinaryOp::NotEqual
                    },
                    ty,
                )
            }
            BinaryOp::Less | BinaryOp::LessEqual | BinaryOp::Greater | BinaryOp::GreaterEqual => {
                let ty = if hir_left.ty() == &Type::Unknown
                    || hir_right.ty() == &Type::Unknown
                    || (hir_left.ty().is_numeric()
                        && hir_right.ty().is_numeric()
                        && hir_left.ty().is_compatible(hir_right.ty()))
                {
                    Type::Bool
                } else {
                    self.errors.push(Diagnostic::error(
                        "E2001",
                        format!(
                            "type mismatch: cannot order `{}` and `{}`",
                            hir_left.ty(),
                            hir_right.ty()
                        ),
                        span,
                    ));
                    Type::Error
                };
                let op = match op {
                    BinaryOp::Less => HirBinaryOp::Less,
                    BinaryOp::LessEqual => HirBinaryOp::LessEqual,
                    BinaryOp::Greater => HirBinaryOp::Greater,
                    BinaryOp::GreaterEqual => HirBinaryOp::GreaterEqual,
                    _ => unreachable!(),
                };
                (op, ty)
            }
            BinaryOp::And | BinaryOp::Or => {
                let ty = if hir_left.ty() == &Type::Unknown
                    || hir_right.ty() == &Type::Unknown
                    || (hir_left.ty() == &Type::Bool && hir_right.ty() == &Type::Bool)
                {
                    Type::Bool
                } else {
                    self.errors.push(Diagnostic::error(
                                "E2001",
                                format!(
                                    "type mismatch: logical operator requires bool operands, found `{}` and `{}`",
                                    hir_left.ty(),
                                    hir_right.ty()
                                ),
                                span,
                            ));
                    Type::Error
                };
                (
                    if matches!(op, BinaryOp::And) {
                        HirBinaryOp::And
                    } else {
                        HirBinaryOp::Or
                    },
                    ty,
                )
            }
        };

        Some(HirExpr::Binary {
            left: Box::new(hir_left),
            op: hir_op,
            right: Box::new(hir_right),
            ty: ret_ty,
            span,
        })
    }

    /// `printf("%d items\n", n)`: joins the constant text with one call into
    /// std.stdio for each `%` part. `fprintf` begins with the file.
    fn analyse_format(&mut self, name: &str, args: &[Expr], span: Span) -> Option<HirExpr> {
        let (file, args) = match (name, args) {
            ("fprintf", [file, rest @ ..]) => (Some(file), rest),
            (_, args) => (None, args),
        };
        let Some((Expr::String(format, _), args)) = args.split_first() else {
            self.format_error(format!("`{name}` needs its format as constant text"), span);
            return Some(HirExpr::String(String::new(), Type::Error, span));
        };
        let mut args = args.iter();
        let text = |s: String| HirExpr::String(s, Type::String, span);
        let join = |a: HirExpr, b: HirExpr| HirExpr::Binary {
            left: Box::new(a),
            op: HirBinaryOp::Add,
            right: Box::new(b),
            ty: Type::String,
            span,
        };
        let mut parts: Vec<HirExpr> = vec![];
        let mut plain = String::new();
        let mut chars = format.chars().peekable();
        while let Some(c) = chars.next() {
            if c != '%' {
                plain.push(c);
                continue;
            }
            if chars.peek() == Some(&'%') {
                chars.next();
                plain.push('%');
                continue;
            }
            if !plain.is_empty() {
                parts.push(text(std::mem::take(&mut plain)));
            }
            let mut spec = text(String::new());
            let mut literal = String::new();
            let kind = loop {
                match chars.next() {
                    Some(c) if c.is_ascii_digit() || "-+ #.".contains(c) => literal.push(c),
                    // The types of the arguments are known, so sizes add nothing.
                    Some('h' | 'l' | 'j' | 'z' | 't') => {}
                    Some('*') => {
                        let Some(width) = args.next() else {
                            self.format_error("`*` needs an argument".into(), span);
                            return Some(text(String::new()));
                        };
                        let width = self.analyse_expr(width, Some(&Type::I64))?;
                        if !width.ty().is_integer() {
                            self.format_error("`*` needs a whole number".into(), width.span());
                        }
                        let ty = Type::Function(FunctionType {
                            params: vec![Type::Unknown],
                            ret: Box::new(Type::String),
                        });
                        let number = HirExpr::Call {
                            callee: Box::new(HirExpr::Identifier("to_string".into(), ty, span)),
                            args: vec![width],
                            ty: Type::String,
                            span,
                        };
                        spec = join(join(spec, text(std::mem::take(&mut literal))), number);
                    }
                    other => break other,
                }
            };
            spec = match spec {
                HirExpr::String(..) => text(literal),
                spec => join(spec, text(literal)),
            };
            let Some(kind) = kind.filter(|k| "diuxXocsfFeEgGp".contains(*k)) else {
                self.format_error("unknown `%` part in the format".into(), span);
                return Some(text(String::new()));
            };
            let Some(arg) = args.next() else {
                self.format_error(format!("`%{kind}` has no argument"), span);
                return Some(text(String::new()));
            };
            let expected = match kind {
                's' => Type::Pointer(Box::new(Type::U8)),
                'p' => any_pointer(),
                'f' | 'F' | 'e' | 'E' | 'g' | 'G' => Type::F64,
                _ => Type::I64,
            };
            let value = self.analyse_expr(arg, Some(&expected))?;
            let ty = value.ty().clone();
            if !(expected.is_compatible(&ty) || kind == 'p' && matches!(ty, Type::Pointer(_))) {
                self.format_error(format!("`%{kind}` cannot show `{ty}`"), arg.span());
            }
            let number = |n: i64| HirExpr::Integer(n, Type::I64, span);
            let letter = HirExpr::Integer(kind as i64, Type::I32, span);
            let (function, values) = match kind {
                's' => ("std_format_text", vec![value, spec]),
                'c' => ("std_format_char", vec![value, spec]),
                'f' | 'F' | 'e' | 'E' | 'g' | 'G' => {
                    ("std_format_float", vec![value, letter, spec])
                }
                _ => {
                    let bits = match ty {
                        Type::I64
                        | Type::U64
                        | Type::UIntPtr
                        | Type::PhysAddr
                        | Type::VirtAddr
                        | Type::Handle(_)
                        | Type::Pointer(_) => 64,
                        _ => 32,
                    };
                    let value = match kind {
                        'p' => special("@ptr", vec![value], Type::I64, span),
                        _ => value,
                    };
                    ("std_format_whole", vec![value, number(bits), letter, spec])
                }
            };
            parts.push(self.known_call(function, values, span)?);
        }
        if args.next().is_some() {
            self.format_error("more arguments than `%` parts".into(), span);
        }
        if !plain.is_empty() {
            parts.push(text(plain));
        }
        let whole = parts
            .into_iter()
            .reduce(join)
            .unwrap_or(text(String::new()));
        if name == "format" {
            return Some(whole);
        }
        let whole = special("@ptr", vec![whole], Type::Pointer(Box::new(Type::U8)), span);
        let file = match file {
            Some(file) => self.analyse_expr(file, None)?,
            None => self.known_call("stdout", vec![], span)?,
        };
        if !matches!(file.ty(), Type::Pointer(inner) if **inner == Type::Struct("File".into())) {
            self.format_error("`fprintf` begins with a file".into(), file.span());
        }
        self.known_call("fputs", vec![whole, file], span)
    }

    /// `sscanf(line, "%d %s", &n, word)`, like `analyse_format`: one call into
    /// std.stdio for each part, each inside the next.
    fn analyse_scan(&mut self, name: &str, args: &[Expr], span: Span) -> Option<HirExpr> {
        let failed = Some(HirExpr::Integer(0, Type::Error, span));
        let (source, args) = match (name, args) {
            ("scanf", args) => (None, args),
            (_, [source, rest @ ..]) => (Some(source), rest),
            _ => (None, args),
        };
        let Some((Expr::String(format, _), args)) = args.split_first() else {
            self.format_error(format!("`{name}` needs its format as constant text"), span);
            return failed;
        };
        let bytes = Type::Pointer(Box::new(Type::U8));
        let null = || HirExpr::Integer(0, any_pointer(), span);
        let number = |n: i64, ty: Type| HirExpr::Integer(n, ty, span);
        let text = |s: String| {
            let s = HirExpr::String(s, Type::String, span);
            special("@ptr", vec![s], Type::Pointer(Box::new(Type::U8)), span)
        };
        let opened = match (name, source) {
            ("sscanf", Some(source)) => {
                let source = self.analyse_expr(source, Some(&bytes))?;
                if !bytes.is_compatible(source.ty()) {
                    self.format_error("`sscanf` begins with the text".into(), source.span());
                }
                vec![null(), source]
            }
            (_, Some(file)) => {
                let file = self.analyse_expr(file, None)?;
                if !matches!(file.ty(), Type::Pointer(i) if **i == Type::Struct("File".into())) {
                    self.format_error("`fscanf` begins with a file".into(), file.span());
                }
                vec![file, null()]
            }
            _ => vec![self.known_call("stdin", vec![], span)?, null()],
        };
        let mut state = self.known_call("std_scan_open", opened, span)?;
        let mut args = args.iter();
        let mut plain = String::new();
        let mut chars = format.chars().peekable();
        while let Some(c) = chars.next() {
            if c != '%' {
                plain.push(c);
                continue;
            }
            if chars.peek() == Some(&'%') {
                chars.next();
                // Like C, `%%` skips white space first.
                plain.push_str(" %");
                continue;
            }
            if !plain.is_empty() {
                let plain = text(std::mem::take(&mut plain));
                state = self.known_call("std_scan_text", vec![state, plain], span)?;
            }
            let mut keep = true;
            let mut width = 0i64;
            let kind = loop {
                match chars.next() {
                    Some('*') => keep = false,
                    Some(c) if c.is_ascii_digit() => {
                        width = (width * 10 + i64::from(c as u8 - b'0')).min(1 << 40);
                    }
                    Some('h' | 'l' | 'j' | 'z' | 't' | 'L') => {}
                    other => break other,
                }
            };
            let Some(kind) = kind.filter(|k| "diuxXopfFeEgGasc[n".contains(*k)) else {
                self.format_error("unknown `%` part in the format".into(), span);
                return failed;
            };
            let mut set = String::new();
            if kind == '[' {
                if chars.peek() == Some(&'^') {
                    set.push(chars.next().unwrap());
                }
                // `]` right at the start belongs to the set.
                if chars.peek() == Some(&']') {
                    set.push(chars.next().unwrap());
                }
                loop {
                    match chars.next() {
                        Some(']') => break,
                        Some(c) => set.push(c),
                        None => {
                            self.format_error("`%[` needs `]`".into(), span);
                            return failed;
                        }
                    }
                }
            }
            let mut place = null();
            let mut size = 0;
            if keep {
                let Some(arg) = args.next() else {
                    self.format_error(format!("`%{kind}` has no argument"), span);
                    return failed;
                };
                place = self.analyse_expr(arg, None)?;
                let ty = place.ty().clone();
                let inner = match &ty {
                    Type::Pointer(inner) => inner.as_ref().clone(),
                    _ => Type::Error,
                };
                let good = match kind {
                    's' | '[' | 'c' => matches!(inner, Type::U8 | Type::I8),
                    'f' | 'F' | 'e' | 'E' | 'g' | 'G' | 'a' => inner.is_float(),
                    'n' => matches!(inner, Type::I32 | Type::I64),
                    'p' => matches!(inner, Type::Pointer(_)),
                    _ => inner.is_integer(),
                };
                if !good && ty != Type::Error {
                    self.format_error(
                        format!("`%{kind}` needs the address of a fitting variable, not `{ty}`"),
                        arg.span(),
                    );
                }
                size = match inner {
                    Type::I8 | Type::U8 => 1,
                    Type::I16 | Type::U16 => 2,
                    Type::I32 | Type::U32 | Type::F32 => 4,
                    _ => 8,
                };
                if !matches!(kind, 's' | '[' | 'c') {
                    place = special("@ptr", vec![place], any_pointer(), span);
                }
            }
            let (function, values) = match kind {
                's' | '[' | 'c' => (
                    "std_scan_chars",
                    vec![
                        state,
                        number(kind as i64, Type::I32),
                        text(set),
                        number(width, Type::I64),
                        place,
                        HirExpr::Bool(keep, Type::Bool, span),
                    ],
                ),
                'f' | 'F' | 'e' | 'E' | 'g' | 'G' | 'a' => (
                    "std_scan_float",
                    vec![
                        state,
                        number(width, Type::I64),
                        place,
                        number(size, Type::I64),
                    ],
                ),
                'n' => (
                    "std_scan_place",
                    vec![state, place, number(size, Type::I64)],
                ),
                _ => {
                    let base = match kind {
                        'x' | 'X' | 'p' => 16,
                        'o' => 8,
                        'i' => 0,
                        _ => 10,
                    };
                    (
                        "std_scan_whole",
                        vec![
                            state,
                            number(base, Type::I32),
                            HirExpr::Bool(!matches!(kind, 'd' | 'i'), Type::Bool, span),
                            number(width, Type::I64),
                            place,
                            number(size, Type::I64),
                        ],
                    )
                }
            };
            state = self.known_call(function, values, span)?;
        }
        if args.next().is_some() {
            self.format_error("more arguments than `%` parts".into(), span);
        }
        if !plain.is_empty() {
            state = self.known_call("std_scan_text", vec![state, text(plain)], span)?;
        }
        self.known_call("std_scan_close", vec![state], span)
    }

    fn format_error(&mut self, message: String, span: Span) {
        self.errors.push(Diagnostic::error("E2021", message, span));
    }

    fn known_call(&mut self, name: &str, args: Vec<HirExpr>, span: Span) -> Option<HirExpr> {
        let ty = self.available(name)?.ty;
        let Type::Function(ft) = &ty else {
            return None;
        };
        Some(HirExpr::Call {
            ty: ft.ret.as_ref().clone(),
            callee: Box::new(HirExpr::Identifier(name.into(), ty, span)),
            args,
            span,
        })
    }

    /// Calls a function held in a variable, field or element.
    fn analyse_pointer_call(
        &mut self,
        function: HirExpr,
        args: &[Expr],
        span: Span,
    ) -> Option<HirExpr> {
        let Type::Function(ft) = function.ty().clone() else {
            return None;
        };
        // The same checks as for a method, whose first argument is given.
        let mut params = vec![Type::Unknown];
        params.extend(ft.params);
        let call = FunctionType {
            params,
            ret: ft.ret,
        };
        self.analyse_method_call(function, "@call".into(), call, args, span)
    }

    fn address_of(&mut self, operand: HirExpr, span: Span) -> HirExpr {
        let ty = operand.ty().clone();
        let good = is_place(&operand)
            && !self.is_array_field(&operand)
            && !matches!(
                ty,
                Type::List(_) | Type::Unknown | Type::Error | Type::Optional(_)
            )
            && !matches!(&operand, HirExpr::Identifier(name, _, _)
                if self.lookup_hir(name).is_some_and(|s| s.kind == SymbolKind::Builtin));
        if !good {
            self.errors.push(Diagnostic::error(
                "E2018",
                "`&` needs a variable, field or pointer element",
                span,
            ));
        }
        special("@address", vec![operand], Type::Pointer(Box::new(ty)), span)
    }

    /// `to_ptr(x)`, `to_addr(p)` and `size_of(T)`, which have no fixed types.
    fn analyse_pointer_builtin(
        &mut self,
        name: &str,
        args: &[Expr],
        span: Span,
    ) -> Option<Option<HirExpr>> {
        if !matches!(
            name,
            "to_ptr"
                | "to_addr"
                | "size_of"
                | "fn_keeps"
                | "list_ptr"
                | "phys_to_virt"
                | "virt_to_phys"
        ) {
            return None;
        }
        let mut fail = |message: String| {
            self.errors.push(Diagnostic::error("E2018", message, span));
            Some(Some(HirExpr::Integer(0, Type::Error, span)))
        };
        let [arg] = args else {
            return fail(format!("`{name}` takes one argument"));
        };
        if name == "size_of" {
            let named = match arg {
                Expr::Identifier(n, _) if self.lookup(n).is_none() => {
                    self.resolve_known_type_name(n)
                }
                _ => Type::Unknown,
            };
            let ty = match named {
                Type::Unknown => self.analyse_expr(arg, None)?.ty().clone(),
                ty => ty,
            };
            let sample = HirExpr::Integer(0, ty, span);
            return Some(Some(special("@size", vec![sample], Type::I64, span)));
        }
        let value = self.analyse_expr(arg, None)?;
        let ty = value.ty().clone();
        if name == "list_ptr" {
            // Good until the list grows.
            if !matches!(&ty, Type::List(inner) if inner.is_numeric() || **inner == Type::Unknown) {
                let message = format!("`list_ptr` takes a list of numbers, not `{ty}`");
                self.errors.push(Diagnostic::error("E2018", message, span));
                return Some(None);
            }
            let to = Type::Pointer(Box::new(Type::F64));
            return Some(Some(special("@list_data", vec![value], to, span)));
        }
        if name == "fn_keeps" {
            let Type::Function(ft) = ty else {
                let message = format!("`fn_keeps` takes a function, not `{ty}`");
                self.errors.push(Diagnostic::error("E2018", message, span));
                return Some(None);
            };
            // The answer needs the whole program, so it is filled in later.
            let known = self.keeps.iter().position(|known| *known == ft);
            let number = known.unwrap_or_else(|| {
                self.keeps.push(ft);
                self.keeps.len() - 1
            });
            return Some(Some(special(
                &format!("agi_keeps_{number}"),
                vec![],
                Type::Bool,
                span,
            )));
        }
        if name == "phys_to_virt" || name == "virt_to_phys" {
            // The kernel maps memory one to one, so the number is the same;
            // the conversion is what has to be written down (AGMEM-016H).
            let (from, to) = if name == "phys_to_virt" {
                (Type::PhysAddr, Type::VirtAddr)
            } else {
                (Type::VirtAddr, Type::PhysAddr)
            };
            let plain = ty.is_integer() && !ty.is_tagged_number() && ty != Type::UIntPtr;
            if ty != from && !plain && ty != Type::Error && ty != Type::Unknown {
                let message = format!("`{name}` takes a `{from}` (or a plain number), not `{ty}`");
                self.errors.push(Diagnostic::error("E2018", message, span));
                return Some(Some(HirExpr::Integer(0, Type::Error, span)));
            }
            return Some(Some(special("@ptr", vec![value], to, span)));
        }
        if matches!(ty, Type::PhysAddr | Type::Handle(_)) {
            // A physical address is not a CPU address, and a handle is not an
            // address at all; neither becomes a pointer.
            let hint = if ty == Type::PhysAddr {
                "; use `phys_to_virt` first"
            } else {
                ""
            };
            let message = format!("`{name}` cannot convert `{ty}`{hint}");
            self.errors.push(Diagnostic::error("E2018", message, span));
            return Some(Some(HirExpr::Integer(0, Type::Error, span)));
        }
        let pointer = matches!(ty, Type::Pointer(_) | Type::Function(_) | Type::String);
        if !pointer && !ty.is_integer() && ty != Type::Error {
            return Some(Some({
                self.errors.push(Diagnostic::error(
                    "E2018",
                    format!("`{name}` cannot convert `{ty}`"),
                    span,
                ));
                HirExpr::Integer(0, Type::Error, span)
            }));
        }
        let to = match name {
            "to_ptr" => Type::Pointer(Box::new(Type::Unknown)),
            // An address, as a number kept apart from other numbers.
            "to_addr" if pointer => Type::UIntPtr,
            _ => Type::I64,
        };
        Some(Some(special("@ptr", vec![value], to, span)))
    }

    /// `p + n`, `p - n` and `p - q` count in elements, as in C.
    /// (Addresses as numbers, `uintptr`, are in address_arithmetic.)
    fn pointer_arithmetic(
        &mut self,
        left: &HirExpr,
        op: BinaryOp,
        right: &HirExpr,
        span: Span,
    ) -> Option<HirExpr> {
        let Type::Pointer(inner) = left.ty() else {
            return None;
        };
        let (op, ty) = match (op, right.ty()) {
            (BinaryOp::Add, ty) if ty.is_integer() => (HirBinaryOp::Add, left.ty().clone()),
            (BinaryOp::Subtract, ty) if ty.is_integer() => {
                (HirBinaryOp::Subtract, left.ty().clone())
            }
            (BinaryOp::Subtract, ty) if ty == left.ty() => (HirBinaryOp::Subtract, Type::I64),
            (BinaryOp::Less, ty) if ty == left.ty() => (HirBinaryOp::Less, Type::Bool),
            (BinaryOp::LessEqual, ty) if ty == left.ty() => (HirBinaryOp::LessEqual, Type::Bool),
            (BinaryOp::Greater, ty) if ty == left.ty() => (HirBinaryOp::Greater, Type::Bool),
            (BinaryOp::GreaterEqual, ty) if ty == left.ty() => {
                (HirBinaryOp::GreaterEqual, Type::Bool)
            }
            _ => return None,
        };
        if inner.as_ref() == &Type::Unknown && !matches!(ty, Type::Bool) {
            self.errors.push(Diagnostic::error(
                "E2019",
                "`ptr` has no element type; store it in a `ptr<T>` variable first",
                span,
            ));
        }
        Some(HirExpr::Binary {
            left: Box::new(left.clone()),
            op,
            right: Box::new(right.clone()),
            ty,
            span,
        })
    }

    fn analyse_global(&mut self, global: &Stmt) -> Option<agilang_ir::HirGlobal> {
        let Stmt::Let {
            name,
            ty: type_ref,
            value,
            mutable,
            span,
        } = global
        else {
            return None;
        };
        let declared = type_ref.as_ref().map(|t| self.resolve_type_ref(t));
        let later = generics::made_at_start(value);
        let hir = match (&declared, later) {
            (Some(ty), true) => special("@zero", vec![], ty.clone(), *span),
            (None, true) => {
                self.errors.push(Diagnostic::error(
                    "E2020",
                    "a variable outside functions that is not a constant needs a type",
                    *span,
                ));
                return None;
            }
            _ => self.analyse_expr(value, declared.as_ref())?,
        };
        let ty = declared.unwrap_or_else(|| hir.ty().clone());
        let constant = match &hir {
            _ if later => true,
            HirExpr::Integer(..) | HirExpr::Float(..) | HirExpr::Bool(..) => true,
            HirExpr::String(..) => ty == Type::String,
            HirExpr::EnumVariant { .. } => true,
            _ => false,
        };
        if !constant || (!ty.is_compatible(hir.ty()) && ty != Type::Error) {
            self.errors.push(Diagnostic::error(
                "E2020",
                "a variable outside functions starts with a constant: a number, text, `true`, `false` or `null`",
                value.span(),
            ));
        }
        // Text made by a function is released when that function returns.
        if ty == Type::String && *mutable {
            self.errors.push(Diagnostic::error(
                "E2020",
                "text outside functions must be `const`; use a `ptr<u8>` for text that changes",
                *span,
            ));
        }
        let symbol = Symbol {
            name: name.clone(),
            kind: if *mutable {
                SymbolKind::Local
            } else {
                SymbolKind::Constant
            },
            ty: ty.clone(),
            span: *span,
            mutable: *mutable,
        };
        let builtin = self.scopes[0]
            .get(name)
            .is_some_and(|s| s.kind == SymbolKind::Builtin);
        if builtin {
            self.scopes[0].symbols.insert(name.clone(), symbol);
        } else if self.scopes[0].insert(symbol).is_err() {
            self.errors.push(Diagnostic::error(
                "E1002",
                format!("duplicate symbol `{name}`"),
                *span,
            ));
        }
        Some(agilang_ir::HirGlobal {
            name: name.clone(),
            ty,
            value: hir,
            span: *span,
        })
    }

    fn check_literal_range(&mut self, value: i64, ty: &Type, span: Span) {
        if let Some((low, high)) = ty.small_integer_range() {
            if value < low || value > high {
                self.errors.push(Diagnostic::error(
                    "E2016",
                    format!("{value} does not fit `{ty}`, which holds {low} to {high}"),
                    span,
                ));
            }
        }
    }

    fn analyse_method_call(
        &mut self,
        object: HirExpr,
        method: String,
        ft: FunctionType,
        args: &[Expr],
        span: Span,
    ) -> Option<HirExpr> {
        let arranged = self.arranged(&method, 1, args, span);
        let args = arranged.as_deref().unwrap_or(args);
        if ft.params.len() != args.len() + 1 {
            self.errors.push(Diagnostic::error(
                "E2002",
                format!(
                    "argument count mismatch: method expects {} arguments, but {} were provided",
                    ft.params.len() - 1,
                    args.len()
                ),
                span,
            ));
        }
        let mut hir_args = vec![object];
        for (i, arg) in args.iter().enumerate() {
            let expected = ft.params.get(i + 1);
            let Some(hir_arg) = self.analyse_expr(arg, expected) else {
                continue;
            };
            if let Some(expected) = expected {
                if !expected.is_compatible(hir_arg.ty()) {
                    self.errors.push(Diagnostic::error(
                        "E2003",
                        format!(
                            "argument type mismatch: expected `{expected}`, found `{}`",
                            hir_arg.ty()
                        ),
                        hir_arg.span(),
                    ));
                }
            }
            hir_args.push(hir_arg);
        }
        let ty = ft.ret.as_ref().clone();
        Some(HirExpr::Call {
            callee: Box::new(HirExpr::Identifier(method, Type::Function(ft), span)),
            args: hir_args,
            ty,
            span,
        })
    }

    fn analyse_builtin_call(
        &mut self,
        name: &str,
        hir_callee: &HirExpr,
        args: &[Expr],
        span: Span,
    ) -> Option<HirExpr> {
        let sym = self.lookup(name)?;
        if sym.kind != SymbolKind::Builtin {
            return None;
        }

        let mut hir_args = vec![];
        let mut expect_numeric = false;
        let mut min_args = 0usize;
        let mut exact_args: Option<usize> = None;
        let mut allow_numeric_list_overload = false;
        let mut q_last_numeric = false;

        match name {
            "print" => {
                min_args = 1;
            }
            "sum" | "product" | "mean" | "variance" | "stddev" | "median" | "mode" => {
                min_args = 1;
                expect_numeric = true;
                allow_numeric_list_overload = true;
            }
            "append" => {
                exact_args = Some(2);
            }
            "len" => {
                exact_args = Some(1);
            }
            "gpu_matmul" => {
                exact_args = Some(6);
            }
            "get" | "get_json" => {
                exact_args = Some(2);
            }
            "post" | "post_json" => {
                exact_args = Some(3);
            }
            "percentile" | "quantile" => {
                min_args = 2;
                expect_numeric = true;
                q_last_numeric = true;
                allow_numeric_list_overload = true;
            }
            "min" | "max" | "pow" | "hypot" | "log" | "atan2" => {
                exact_args = Some(2);
                expect_numeric = true;
            }
            "clamp" => {
                exact_args = Some(3);
                expect_numeric = true;
            }
            "abs" | "sign" | "sqrt" | "cbrt" | "exp" | "exp2" | "ln" | "log2" | "log10" | "sin"
            | "cos" | "tan" | "asin" | "acos" | "atan" | "floor" | "ceil" | "round" | "trunc"
            | "fract" | "is_nan" | "is_finite" | "is_infinite" => {
                exact_args = Some(1);
                expect_numeric = true;
            }
            _ => return None,
        }

        if let Some(count) = exact_args {
            if args.len() != count {
                self.errors.push(Diagnostic::error(
                    "E2002",
                    format!(
                        "argument count mismatch: function expects {} arguments, but {} were provided",
                        count,
                        args.len()
                    ),
                    span,
                ));
            }
        } else if args.len() < min_args {
            self.errors.push(Diagnostic::error(
                "E2002",
                format!(
                    "argument count mismatch: function expects at least {} argument{}, but {} were provided",
                    min_args,
                    if min_args == 1 { "" } else { "s" },
                    args.len()
                ),
                span,
            ));
        }

        for (idx, arg) in args.iter().enumerate() {
            let expected = if expect_numeric {
                if allow_numeric_list_overload {
                    if q_last_numeric {
                        if idx == 0 {
                            if args.len() == 2 {
                                None
                            } else {
                                Some(&Type::F64)
                            }
                        } else {
                            Some(&Type::F64)
                        }
                    } else if args.len() == 1 {
                        None
                    } else {
                        Some(&Type::F64)
                    }
                } else {
                    Some(&Type::F64)
                }
            } else {
                None
            };
            if let Some(hir_arg) = self.analyse_expr(arg, expected) {
                if expect_numeric
                    && !hir_arg.ty().is_numeric()
                    && hir_arg.ty() != &Type::Error
                    && !(allow_numeric_list_overload
                        && idx == 0
                        && Self::is_numeric_list_type(hir_arg.ty()))
                {
                    self.errors.push(Diagnostic::error(
                        "E2003",
                        format!(
                            "argument type mismatch: function `{}` expects numeric arguments, found `{}`",
                            name,
                            hir_arg.ty()
                        ),
                        hir_arg.span(),
                    ));
                }
                hir_args.push(hir_arg);
            }
        }

        if allow_numeric_list_overload {
            if q_last_numeric {
                if args.len() == 2 && !hir_args.is_empty() {
                    let first_ok = hir_args[0].ty().is_numeric()
                        || Self::is_numeric_list_type(hir_args[0].ty());
                    if !first_ok {
                        self.errors.push(Diagnostic::error(
                            "E2003",
                            format!(
                                "argument type mismatch: function `{}` expects first argument as a numeric list or number",
                                name
                            ),
                            hir_args[0].span(),
                        ));
                    }
                }
            } else if args.len() == 1 && !hir_args.is_empty() {
                let only_ok =
                    hir_args[0].ty().is_numeric() || Self::is_numeric_list_type(hir_args[0].ty());
                if !only_ok {
                    self.errors.push(Diagnostic::error(
                        "E2003",
                        format!(
                            "argument type mismatch: function `{}` expects a numeric value or numeric list",
                            name
                        ),
                        hir_args[0].span(),
                    ));
                }
            }
        }

        if name == "append" && hir_args.len() == 2 {
            if !Self::is_numeric_list_type(hir_args[0].ty()) {
                self.errors.push(Diagnostic::error(
                    "E2003",
                    "argument type mismatch: function `append` expects first argument as numeric list",
                    hir_args[0].span(),
                ));
            }
            if !hir_args[1].ty().is_numeric() && hir_args[1].ty() != &Type::Error {
                self.errors.push(Diagnostic::error(
                    "E2003",
                    format!(
                        "argument type mismatch: function `append` expects numeric value, found `{}`",
                        hir_args[1].ty()
                    ),
                    hir_args[1].span(),
                ));
            }
        }

        if name == "len" && hir_args.len() == 1 && !matches!(hir_args[0].ty(), Type::List(_)) {
            self.errors.push(Diagnostic::error(
                "E2003",
                format!(
                    "argument type mismatch: function `len` expects a list value, found `{}`",
                    hir_args[0].ty()
                ),
                hir_args[0].span(),
            ));
        }

        if name == "gpu_matmul" && hir_args.len() == 6 {
            for (idx, label) in [(0, "first"), (1, "second")] {
                if !Self::is_numeric_list_type(hir_args[idx].ty())
                    && hir_args[idx].ty() != &Type::Error
                {
                    self.errors.push(Diagnostic::error(
                        "E2003",
                        format!(
                            "argument type mismatch: function `gpu_matmul` expects {} argument as numeric list, found `{}`",
                            label,
                            hir_args[idx].ty()
                        ),
                        hir_args[idx].span(),
                    ));
                }
            }
            for (idx, label) in [(2, "m"), (3, "k"), (4, "n"), (5, "policy")] {
                if !hir_args[idx].ty().is_integer() && hir_args[idx].ty() != &Type::Error {
                    self.errors.push(Diagnostic::error(
                        "E2003",
                        format!(
                            "argument type mismatch: function `gpu_matmul` expects integer `{}`, found `{}`",
                            label,
                            hir_args[idx].ty()
                        ),
                        hir_args[idx].span(),
                    ));
                }
            }
            if let HirExpr::Integer(policy, _, policy_span) = &hir_args[5] {
                if !(0..=4).contains(policy) {
                    self.errors.push(Diagnostic::error(
                        "E2003",
                        format!(
                            "invalid dispatch policy {policy} for `gpu_matmul`: expected 0 (CPU), 1 (prefer GPU), 2 (require GPU), 3 (multi-GPU) or 4 (NVIDIA multi-GPU)"
                        ),
                        *policy_span,
                    ));
                }
            }
        }

        if (name == "get" || name == "get_json")
            && hir_args.len() == 2
            && hir_args[1].ty() != &Type::String
            && hir_args[1].ty() != &Type::Error
        {
            self.errors.push(Diagnostic::error(
                "E2003",
                format!(
                    "argument type mismatch: function `{}` expects second argument as string, found `{}`",
                    name, hir_args[1].ty()
                ),
                hir_args[1].span(),
            ));
        }
        if (name == "post" || name == "post_json") && hir_args.len() == 3 {
            if hir_args[1].ty() != &Type::String && hir_args[1].ty() != &Type::Error {
                self.errors.push(Diagnostic::error(
                    "E2003",
                    format!(
                        "argument type mismatch: function `{}` expects second argument as string, found `{}`",
                        name, hir_args[1].ty()
                    ),
                    hir_args[1].span(),
                ));
            }
            if hir_args[2].ty() != &Type::String && hir_args[2].ty() != &Type::Error {
                self.errors.push(Diagnostic::error(
                    "E2003",
                    format!(
                        "argument type mismatch: function `{}` expects third argument as string, found `{}`",
                        name, hir_args[2].ty()
                    ),
                    hir_args[2].span(),
                ));
            }
        }

        let ret_ty = match name {
            "print" | "append" => Type::Void,
            "len" => Type::I64,
            "gpu_matmul" => Type::List(Box::new(Type::F64)),
            "is_nan" | "is_finite" | "is_infinite" => Type::Bool,
            "get" | "post" | "get_json" | "post_json" => Type::String,
            // `mode` currently lowers to NaN when no mode exists.
            "mode" => Type::F64,
            _ => Type::F64,
        };

        Some(HirExpr::Call {
            callee: Box::new(hir_callee.clone()),
            args: hir_args,
            ty: ret_ty,
            span,
        })
    }

    fn is_numeric_list_type(ty: &Type) -> bool {
        match ty {
            Type::List(inner) => inner.is_numeric() || inner.as_ref() == &Type::Unknown,
            _ => false,
        }
    }
}

/// Whether `break` in these lines leaves the loop around them.
fn breaks(body: &[HirStmt]) -> bool {
    body.iter().any(|stmt| match stmt {
        HirStmt::Break { .. } => true,
        HirStmt::If {
            then_body,
            else_body,
            ..
        } => breaks(then_body) || breaks(else_body),
        HirStmt::Match { arms, .. } => arms.iter().any(|arm| breaks(&arm.body)),
        _ => false,
    })
}

fn is_framework_type_name(name: &str) -> bool {
    if name.contains('<') {
        return false;
    }
    name == "map" || name == "bytes" || name.chars().next().map(char::is_uppercase).unwrap_or(false)
}

fn any_pointer() -> Type {
    Type::Pointer(Box::new(Type::Unknown))
}

/// An operation of the compiler itself. No program can use such a name.
/// `uintptr` with 64-bit whole numbers: an address moved by a number of bytes,
/// or masked, is an address (`uintptr`); the distance between two addresses
/// is a number (`i64`). Other operations need the same types, as usual.
fn address_arithmetic(
    left: &HirExpr,
    op: BinaryOp,
    right: &HirExpr,
    span: Span,
) -> Option<HirExpr> {
    let wide = |t: &Type| matches!(t, Type::I64 | Type::U64);
    let (l, r) = (left.ty(), right.ty());
    // `uintptr`, `physaddr` and `virtaddr`: each keeps its kind.
    let address = |t: &Type| matches!(t, Type::UIntPtr | Type::PhysAddr | Type::VirtAddr);
    let kind = if address(l) { l.clone() } else { r.clone() };
    let (hop, ty) = match op {
        BinaryOp::Add if (address(l) && wide(r)) || (wide(l) && address(r)) => {
            (HirBinaryOp::Add, kind)
        }
        BinaryOp::Subtract if address(l) && wide(r) => (HirBinaryOp::Subtract, kind),
        BinaryOp::Subtract if address(l) && l == r => (HirBinaryOp::Subtract, Type::I64),
        BinaryOp::BitAnd if (address(l) && wide(r)) || (wide(l) && address(r)) => {
            (HirBinaryOp::BitAnd, kind)
        }
        BinaryOp::BitOr if address(l) && wide(r) => (HirBinaryOp::BitOr, kind),
        BinaryOp::ShiftRight if address(l) && wide(r) => (HirBinaryOp::ShiftRight, kind),
        BinaryOp::ShiftLeft if address(l) && wide(r) => (HirBinaryOp::ShiftLeft, kind),
        _ => return None,
    };
    Some(HirExpr::Binary {
        left: Box::new(left.clone()),
        op: hop,
        right: Box::new(right.clone()),
        ty,
        span,
    })
}

/// `handle<GpuTensor>`: a tensor in GPU memory, named by the runtime.
fn gpu_tensor() -> Type {
    Type::Handle(Box::new(Type::Struct("GpuTensor".to_string())))
}

fn special(name: &str, args: Vec<HirExpr>, ty: Type, span: Span) -> HirExpr {
    let callee = HirExpr::Identifier(name.into(), Type::Unknown, span);
    HirExpr::Call {
        callee: Box::new(callee),
        args,
        ty,
        span,
    }
}

/// `p.field` means `p[0].field`.
fn through_pointer(object: HirExpr) -> HirExpr {
    let Type::Pointer(inner) = object.ty() else {
        return object;
    };
    if !matches!(inner.as_ref(), Type::Struct(_)) {
        return object;
    }
    let (ty, span) = (inner.as_ref().clone(), object.span());
    HirExpr::Index {
        object: Box::new(object),
        index: Box::new(HirExpr::Integer(0, Type::I64, span)),
        ty,
        span,
    }
}

/// Something with an address: a variable, its fields, or what a pointer names.
fn is_place(expr: &HirExpr) -> bool {
    match expr {
        HirExpr::Identifier(..) => true,
        HirExpr::MemberAccess { object, .. } => is_place(object),
        HirExpr::Index { object, .. } => matches!(object.ty(), Type::Pointer(_)),
        _ => false,
    }
}

/// `fn(A,B)->R` as its parameter and result names.
fn split_function_type(name: &str) -> Option<(Vec<&str>, &str)> {
    let rest = name.strip_prefix("fn(")?;
    let (mut depth, mut start, mut params) = (0, 0, vec![]);
    let bytes = rest.as_bytes();
    for (i, &byte) in bytes.iter().enumerate() {
        match byte {
            b'(' | b'<' => depth += 1,
            b'>' if i > 0 && bytes[i - 1] == b'-' => {}
            b'>' => depth -= 1,
            b',' if depth == 0 => {
                params.push(&rest[start..i]);
                start = i + 1;
            }
            b')' if depth > 0 => depth -= 1,
            b')' => {
                if start < i {
                    params.push(&rest[start..i]);
                }
                return Some((params, rest[i + 1..].strip_prefix("->")?));
            }
            _ => {}
        }
    }
    None
}

fn is_constructor_like_expr(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::Identifier(name, _) if name.chars().next().map(char::is_uppercase).unwrap_or(false)
    )
}

fn pointer_to(ty: Type) -> Type {
    Type::Pointer(Box::new(ty))
}

#[cfg(test)]
mod tests {
    use super::*;
    use agilang_lexer::lex;
    use agilang_parser::parse;
    use agilang_source::SourceFile;

    fn check_source(source_text: &str) -> Result<HirProgram, Vec<Diagnostic>> {
        let source = SourceFile::new("test.agi", source_text);
        let tokens = lex(&source)?;
        let ast = parse(&tokens)?;
        let analyser = Analyser::new();
        let (hir, _) = analyser.analyse(&ast)?;
        Ok(hir)
    }

    #[test]
    fn test_valid_variables() {
        let src =
            "fn main() -> i32:\n    let x: i64 = 10\n    let y: string = \"hello\"\n    return 0\n";
        assert!(check_source(src).is_ok());
    }

    #[test]
    fn test_undefined_symbol() {
        let src = "fn main() -> i32:\n    let x: i32 = y\n    return 0\n";
        let errs = check_source(src).unwrap_err();
        assert!(errs.iter().any(|e| e.code == "E1001"));
    }

    #[test]
    fn test_duplicate_symbol() {
        let src =
            "fn main() -> i32:\n    let x: i32 = 10\n    let x: string = \"hello\"\n    return 0\n";
        let errs = check_source(src).unwrap_err();
        assert!(errs.iter().any(|e| e.code == "E1002"));
    }

    #[test]
    fn test_numeric_builtins_valid() {
        let src = "fn main() -> i32:\n    let x = sqrt(9.0)\n    let y = pow(2.0, 8.0)\n    let z = mean(1.0, 2.0, 3.0, 4.0)\n    print(x, y, z)\n    return 0\n";
        assert!(check_source(src).is_ok());
    }

    #[test]
    fn test_numeric_builtin_type_mismatch() {
        let src = "fn main() -> i32:\n    let x = sqrt(\"nope\")\n    return 0\n";
        let errs = check_source(src).unwrap_err();
        assert!(errs.iter().any(|e| e.code == "E2003"));
    }

    #[test]
    fn bitwise_operators_need_matching_integers() {
        let ok = "fn main() -> i32:\n    let a: i64 = 12\n    let b: i64 = (a & 10) | (a ^ 3) | ~a | (a << 2) | (a >> 1)\n    print(b)\n    return 0\n";
        assert!(check_source(ok).is_ok());
        for bad in ["3.5 & 1.0", "1 | 2.0", "~1.5", "true ^ false", "\"a\" << 1"] {
            let src = format!("fn main() -> i32:\n    let x = {bad}\n    return 0\n");
            assert!(check_source(&src).is_err(), "{bad}");
        }
    }

    #[test]
    fn remainder_rejects_floating_point() {
        let src = "fn main() -> i32:\n    let invalid = 3.5 % 2.0\n    return 0\n";
        assert!(check_source(src).is_err());
    }

    #[test]
    fn test_gpu_matmul_returns_numeric_list() {
        let src = "fn main() -> i32:\n    let a = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0]\n    let b = [7.0, 8.0, 9.0, 10.0, 11.0, 12.0]\n    let c = gpu_matmul(a, b, 2, 3, 2, 2)\n    print(c[0], len(c))\n    return 0\n";
        assert!(check_source(src).is_ok());
        for policy in [3, 4] {
            let multi = src.replace(", 2)\n", &format!(", {policy})\n"));
            assert!(check_source(&multi).is_ok());
        }
    }

    #[test]
    fn test_gpu_tensor_builtins_are_typed() {
        let src = "fn main() -> i32:\n    let h: i64 = gpu_tensor_new(4)\n    let xs: array = [1.0, 2.0]\n    let s: i64 = gpu_tensor_write(h, 0, xs, 0, 2)\n    let r: array = gpu_tensor_read(h, 0, 2)\n    let m: i64 = gpu_tensor_matmul(h, 0, h, 0, h, 0, 1, 1, 1, 0)\n    print(len(r), s, m, gpu_tensor_release(h), gpu_tensor_count(), gpu_tensor_status())\n    return 0\n";
        assert!(check_source(src).is_ok());
        let list_as_length = "fn main() -> i32:\n    let xs: array = [1.0]\n    let h: i64 = gpu_tensor_new(xs)\n    return 0\n";
        assert!(check_source(list_as_length).is_err());
        let number_as_data =
            "fn main() -> i32:\n    let s: i64 = gpu_tensor_write(1, 0, 2.0, 0, 1)\n    return 0\n";
        assert!(check_source(number_as_data).is_err());
        let missing_flags = "fn main() -> i32:\n    let s: i64 = gpu_tensor_matmul(1, 0, 2, 0, 3, 0, 1, 1, 1)\n    return 0\n";
        assert!(check_source(missing_flags).is_err());
    }

    #[test]
    fn test_gpu_elementwise_builtins_are_typed() {
        let src = "fn main() -> i32:\n    let xs: array = [1.0, 2.0]\n    let a: i64 = gpu_tensor_write_strided(1, 0, xs, 0, 2, 1)\n    let b: i64 = gpu_tensor_fill(1, 0, 2, 0.5)\n    let c: i64 = gpu_tensor_axpy(1, 0, 2, 0, 2, -1.0)\n    let d: i64 = gpu_tensor_adamw(1, 2, 3, 4, 0, 2, 1, 0.01, 0.9, 0.999, 0.00000001, 0.0)\n    let e: i64 = gpu_tensor_read_into(1, 0, 2, xs, 0)\n    print(a, b, c, d, e)\n    return 0\n";
        assert!(check_source(src).is_ok());
        let missing_decay = "fn main() -> i32:\n    let d: i64 = gpu_tensor_adamw(1, 2, 3, 4, 0, 2, 1, 0.01, 0.9, 0.999, 0.00000001)\n    return 0\n";
        assert!(check_source(missing_decay).is_err());
        let list_as_value = "fn main() -> i32:\n    let xs: array = [1.0]\n    let b: i64 = gpu_tensor_fill(1, 0, 1, xs)\n    return 0\n";
        assert!(check_source(list_as_value).is_err());
        let kernel = "fn main() -> i32:\n    let hs: list<handle<GpuTensor>> = [1, 2]\n    let k: i64 = gpu_tensor_kernel(1, hs, [0.0, 0.0, 4.0])\n    print(k)\n    return 0\n";
        assert!(check_source(kernel).is_ok());
        // Earlier programs' f64 lists still work (the runtime checks them).
        let float_handles = "fn main() -> i32:\n    let hs: array = [1.0, 2.0]\n    let k: i64 = gpu_tensor_kernel(1, hs, [0.0])\n    return 0\n";
        assert!(check_source(float_handles).is_ok());
        let kernel_scalar =
            "fn main() -> i32:\n    let k: i64 = gpu_tensor_kernel(1, 2, [0.0])\n    return 0\n";
        assert!(check_source(kernel_scalar).is_err());
    }

    #[test]
    fn test_gpu_matmul_rejects_bad_arguments() {
        let wrong_count = "fn main() -> i32:\n    let a = [1.0]\n    let c = gpu_matmul(a, a, 1, 1, 1)\n    return 0\n";
        let errs = check_source(wrong_count).unwrap_err();
        assert!(errs.iter().any(|e| e.code == "E2002"));

        let not_a_list = "fn main() -> i32:\n    let a = [1.0]\n    let c = gpu_matmul(1.0, a, 1, 1, 1, 2)\n    return 0\n";
        let errs = check_source(not_a_list).unwrap_err();
        assert!(errs
            .iter()
            .any(|e| e.message.contains("first argument as numeric list")));

        let float_dim = "fn main() -> i32:\n    let a = [1.0]\n    let c = gpu_matmul(a, a, 1.5, 1, 1, 2)\n    return 0\n";
        let errs = check_source(float_dim).unwrap_err();
        assert!(errs.iter().any(|e| e.message.contains("integer `m`")));

        let bad_policy = "fn main() -> i32:\n    let a = [1.0]\n    let c = gpu_matmul(a, a, 1, 1, 1, 5)\n    return 0\n";
        let errs = check_source(bad_policy).unwrap_err();
        assert!(errs
            .iter()
            .any(|e| e.message.contains("invalid dispatch policy 5")));
    }

    #[test]
    fn test_stats_builtin_list_overload() {
        let src = "fn main() -> i32:\n    let m = mean([1.0, 2.0, 3.0, 4.0])\n    let q = quantile([1.0, 2.0, 3.0, 4.0], 0.5)\n    let p = percentile([1.0, 2.0, 3.0, 4.0], 50.0)\n    print(m, q, p)\n    return 0\n";
        assert!(check_source(src).is_ok());
    }

    #[test]
    fn test_stats_builtin_named_list_overload() {
        let src = "fn main() -> i32:\n    let xs = [1.0, 2.0, 3.0, 4.0]\n    let m = mean(xs)\n    let q = quantile(xs, 0.5)\n    let p = percentile(xs, 50.0)\n    print(m, q, p)\n    return 0\n";
        assert!(check_source(src).is_ok());
    }

    #[test]
    fn test_stats_builtin_list_type_mismatch() {
        let src =
            "fn main() -> i32:\n    let xs = [\"a\", \"b\"]\n    let m = mean(xs)\n    return 0\n";
        let errs = check_source(src).unwrap_err();
        assert!(errs.iter().any(|e| e.code == "E2003"));
    }

    #[test]
    fn test_type_mismatch() {
        let src = "fn main() -> i32:\n    let x: string = 10\n    return 0\n";
        let errs = check_source(src).unwrap_err();
        assert!(errs.iter().any(|e| e.code == "E2001"));
    }

    #[test]
    fn test_argument_count_mismatch() {
        let src = "fn main() -> i32:\n    print()\n    return 0\n";
        let errs = check_source(src).unwrap_err();
        assert!(errs.iter().any(|e| e.code == "E2002"));
    }

    #[test]
    fn test_argument_type_mismatch() {
        let src = "fn main() -> i32:\n    print(10)\n    return 0\n";
        assert!(check_source(src).is_ok());
    }

    #[test]
    fn test_variadic_print() {
        let src = "fn main() -> i32:\n    print(\"value\", 10, true)\n    return 0\n";
        assert!(check_source(src).is_ok());
    }

    #[test]
    fn test_list_index_and_comparison() {
        let src = "fn main() -> i32:\n    let values = [1.0, 2.0, 3.0]\n    let ok: bool = values[0] < values[1]\n    return 0\n";
        assert!(check_source(src).is_ok());
    }

    #[test]
    fn test_mutable_list_index_assignment() {
        let src = "fn main() -> i32:\n    let values = [1.0, 2.0, 3.0]\n    values[0] = 9.0\n    return 0\n";
        assert!(check_source(src).is_ok());
    }

    #[test]
    fn test_list_append_and_len() {
        let src = "fn main() -> i32:\n    let values = [1.0, 2.0, 3.0]\n    append(values, 4.0)\n    let n: i64 = len(values)\n    print(n)\n    return 0\n";
        assert!(check_source(src).is_ok());
    }

    #[test]
    fn test_while_loop_is_lowered() {
        let src = "fn main() -> i32:\n    let value = 0\n    while value < 3:\n        print(value)\n        value = value + 1\n    return 0\n";
        let hir = check_source(src).unwrap();
        assert!(matches!(hir.functions[0].body[1], HirStmt::While { .. }));
    }

    #[test]
    fn test_break_and_continue_are_lowered_inside_loop() {
        let src =
            "fn main() -> i32:\n    while true:\n        continue\n        break\n    return 0\n";
        let hir = check_source(src).unwrap();
        match &hir.functions[0].body[0] {
            HirStmt::While { body, .. } => {
                assert!(matches!(body[0], HirStmt::Continue { .. }));
                assert!(matches!(body[1], HirStmt::Break { .. }));
            }
            other => panic!("expected while statement, got {other:?}"),
        }
    }

    #[test]
    fn test_break_outside_loop_is_rejected() {
        let src = "fn main() -> i32:\n    break\n    return 0\n";
        let errs = check_source(src).unwrap_err();
        assert!(errs.iter().any(|e| e.code == "E2011"));
    }

    #[test]
    fn test_continue_outside_loop_is_rejected() {
        let src = "fn main() -> i32:\n    continue\n    return 0\n";
        let errs = check_source(src).unwrap_err();
        assert!(errs.iter().any(|e| e.code == "E2012"));
    }

    #[test]
    fn test_immutable_assignment_rejected() {
        let src = "fn main() -> i32:\n    const values = [1.0, 2.0, 3.0]\n    values[0] = 9.0\n    return 0\n";
        let errs = check_source(src).unwrap_err();
        assert!(errs.iter().any(|e| e.code == "E2010"));
    }

    #[test]
    fn test_return_type_mismatch() {
        let src = "fn main() -> i32:\n    return \"hello\"\n";
        let errs = check_source(src).unwrap_err();
        assert!(errs.iter().any(|e| e.code == "E2006"));
    }

    #[test]
    fn test_missing_return() {
        let src = "fn main() -> i32:\n    let x: i32 = 0\n";
        let errs = check_source(src).unwrap_err();
        assert!(errs.iter().any(|e| e.code == "E2008"));
    }

    #[test]
    fn test_enum_variant_equality() {
        let src = "enum Status:\n    Pending\n    Active\n\nfn is_active(status: Status) -> bool:\n    return status == Status.Active\n";
        assert!(check_source(src).is_ok());
    }

    #[test]
    fn test_unknown_enum_variant_is_rejected() {
        let src = "enum Status:\n    Pending\n    Active\n\nfn main() -> bool:\n    return Status.Unknown == Status.Active\n";
        let errs = check_source(src).unwrap_err();
        assert!(errs.iter().any(|e| e.code == "E2106"));
    }

    #[test]
    fn test_exhaustive_match_counts_as_return() {
        let src = "enum Status:\n    Pending\n    Active\n    Suspended\n\nfn status_code(status: Status) -> i32:\n    match status:\n        Status.Pending:\n            return 1\n        Status.Active:\n            return 2\n        Status.Suspended:\n            return 3\n";
        assert!(check_source(src).is_ok());
    }

    #[test]
    fn test_non_exhaustive_match_is_rejected() {
        let src = "enum Status:\n    Pending\n    Active\n    Suspended\n\nfn status_code(status: Status) -> i32:\n    match status:\n        Status.Pending:\n            return 1\n        Status.Active:\n            return 2\n";
        let errs = check_source(src).unwrap_err();
        assert!(errs.iter().any(|e| e.code == "E2205"));
    }

    #[test]
    fn test_match_subject_needs_a_value_to_compare() {
        let number = "fn main() -> i32:\n    match 42:\n        _:\n            return 0\n";
        assert!(check_source(number).is_ok());
        let src = "fn main() -> i32:\n    match [1.0]:\n        _:\n            return 0\n";
        let errs = check_source(src).unwrap_err();
        assert!(errs.iter().any(|e| e.code == "E2201"));
    }

    #[test]
    fn test_type_alias_resolves_to_underlying_type() {
        let src = "type UserId = i64\n\nfn main() -> i32:\n    let id: UserId = 7\n    return id\n";
        let hir = check_source(src).unwrap();
        assert_eq!(hir.aliases.len(), 1);
        assert_eq!(hir.aliases[0].target, Type::I64);
    }

    #[test]
    fn test_unknown_type_alias_target_is_rejected() {
        let src = "type UserId = MissingType\n\nfn main() -> i32:\n    return 0\n";
        let errs = check_source(src).unwrap_err();
        assert!(errs.iter().any(|e| e.code == "E1004"));
    }

    #[test]
    fn test_cyclic_type_alias_is_rejected() {
        let src =
            "type UserId = AccountId\ntype AccountId = UserId\n\nfn main() -> i32:\n    return 0\n";
        let errs = check_source(src).unwrap_err();
        assert!(errs.iter().any(|e| e.code == "E2210"));
    }
    #[test]
    fn test_sys_memory_takes_one_integer_field() {
        let ok = "fn main() -> i32:\n    let t: i64 = sys_memory(0)\n    return 0\n";
        assert!(check_source(ok).is_ok());
        let bad = "fn main() -> i32:\n    let t: i64 = sys_memory(\"total\")\n    return 0\n";
        assert!(check_source(bad).is_err());
        let none = "fn main() -> i32:\n    let t: i64 = sys_memory()\n    return 0\n";
        assert!(check_source(none).is_err());
    }
}
