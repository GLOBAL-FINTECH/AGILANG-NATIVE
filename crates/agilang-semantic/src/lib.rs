use agilang_ast::{
    BinaryOp, EnumDecl, Expr, Function, MatchPattern, Program, Stmt, StructDecl, TypeAliasDecl,
    TypeRef,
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

pub struct Analyser {
    scopes: Vec<SymbolTable>,
    errors: Vec<Diagnostic>,
    current_return_type: Option<Type>,
    current_local_symbols: Vec<Symbol>,
    loop_depth: usize,
    struct_defs: HashMap<String, StructDecl>,
    enum_defs: HashMap<String, EnumDecl>,
    alias_defs: HashMap<String, TypeAliasDecl>,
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
            ("sleep_ms", vec![Type::I64], Type::Void),
            ("sleep_ms_checked", vec![Type::I64], Type::I64),
            ("file_cache_configure", vec![Type::I64], Type::I64),
            ("file_cache_clear", vec![], Type::Void),
            ("file_cache_hits", vec![], Type::I64),
            ("file_cache_bytes", vec![], Type::I64),
            ("file_exists", vec![Type::String], Type::Bool),
            ("file_size", vec![Type::String], Type::I64),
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
            ("net_listen", vec![Type::String, Type::I64], Type::I64),
            ("net_port", vec![Type::I64], Type::I64),
            ("net_accept", vec![Type::I64], Type::I64),
            ("net_connect", vec![Type::String, Type::I64], Type::I64),
            ("net_timeout_ms", vec![Type::I64, Type::I64], Type::I64),
            ("net_status", vec![Type::I64], Type::I64),
            ("net_recv", vec![Type::I64, Type::I64], Type::String),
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
            ("agidb_open", vec![Type::String], Type::I64),
            (
                "agidb_put",
                vec![Type::I64, Type::String, Type::String],
                Type::I64,
            ),
            ("agidb_get", vec![Type::I64, Type::String], Type::String),
            ("agidb_found", vec![Type::I64, Type::String], Type::Bool),
            ("agidb_delete", vec![Type::I64, Type::String], Type::I64),
            (
                "agidb_scan_prefix",
                vec![Type::I64, Type::String],
                Type::String,
            ),
            ("agidb_close", vec![Type::I64], Type::I64),
            ("agidb_txn_begin", vec![Type::I64], Type::I64),
            ("agidb_txn_abort", vec![Type::I64], Type::I64),
            ("agidb_txn_commit", vec![Type::I64], Type::I64),
            ("task_spawn", vec![worker, Type::I64], Type::I64),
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
            (
                "ad_cat",
                vec![Type::I64, Type::I64, Type::I64],
                Type::I64,
            ),
            (
                "ad_stack",
                vec![Type::I64, Type::I64, Type::I64],
                Type::I64,
            ),
            (
                "ad_gqa",
                vec![Type::I64, Type::I64, Type::I64],
                Type::I64,
            ),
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
            ("gpu_tensor_new", vec![Type::I64], Type::I64),
            (
                "gpu_tensor_write",
                vec![
                    Type::I64,
                    Type::I64,
                    Type::List(Box::new(Type::F64)),
                    Type::I64,
                    Type::I64,
                ],
                Type::I64,
            ),
            (
                "gpu_tensor_read",
                vec![Type::I64, Type::I64, Type::I64],
                Type::List(Box::new(Type::F64)),
            ),
            ("gpu_tensor_matmul", vec![Type::I64; 10], Type::I64),
            ("gpu_tensor_release", vec![Type::I64], Type::I64),
            ("gpu_tensor_count", vec![], Type::I64),
            ("gpu_tensor_status", vec![], Type::I64),
            (
                "gpu_tensor_write_strided",
                vec![
                    Type::I64,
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
                    Type::I64,
                    Type::I64,
                    Type::I64,
                    Type::List(Box::new(Type::F64)),
                    Type::I64,
                ],
                Type::I64,
            ),
            (
                "gpu_tensor_fill",
                vec![Type::I64, Type::I64, Type::I64, Type::F64],
                Type::I64,
            ),
            (
                "gpu_tensor_axpy",
                vec![
                    Type::I64,
                    Type::I64,
                    Type::I64,
                    Type::I64,
                    Type::I64,
                    Type::F64,
                ],
                Type::I64,
            ),
            (
                "gpu_tensor_adamw",
                vec![
                    Type::I64,
                    Type::I64,
                    Type::I64,
                    Type::I64,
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
        }
    }

    pub fn analyse(
        mut self,
        program: &Program,
    ) -> Result<(HirProgram, Vec<SymbolTable>), Vec<Diagnostic>> {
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

        // First pass: declare all functions in global scope
        for func in &program.functions {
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
            if let Some(hir_func) = self.analyse_function(func) {
                hir_functions.push(hir_func);
            }
        }

        if self.errors.is_empty() {
            Ok((
                HirProgram {
                    structs: hir_structs,
                    enums: hir_enums,
                    aliases: hir_aliases,
                    functions: hir_functions,
                },
                self.scopes,
            ))
        } else {
            Err(self.errors)
        }
    }

    fn enter_scope(&mut self) {
        self.scopes.push(SymbolTable::new());
    }

    fn exit_scope(&mut self) -> SymbolTable {
        self.scopes.pop().expect("empty scope stack")
    }

    fn declare(&mut self, symbol: Symbol) {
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
        if ty != Type::Unknown || is_framework_type_name(&tr.name) {
            ty
        } else {
            self.errors.push(Diagnostic::error(
                "E1004",
                format!("unknown type `{}`", tr.name),
                tr.span,
            ));
            Type::Error
        }
    }

    fn resolve_known_type_name(&self, name: &str) -> Type {
        self.resolve_known_type_name_inner(name, &mut Vec::new())
    }

    fn resolve_known_type_name_inner(&self, name: &str, trail: &mut Vec<String>) -> Type {
        let ty = Type::from_str(name);
        if ty != Type::Unknown {
            return ty;
        } else if self.struct_defs.contains_key(name) {
            return Type::Struct(name.to_string());
        } else if self.enum_defs.contains_key(name) {
            return Type::Enum(name.to_string());
        }

        if let Some(alias_decl) = self.alias_defs.get(name) {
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
                span: field.span,
            });
        }
        Some(HirStruct {
            name: struct_decl.name.clone(),
            fields,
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
                name: param.name.clone(),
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
            if let Some(hir_stmt) = self.analyse_stmt(stmt) {
                hir_body.push(hir_stmt);
            }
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

        Some(HirFunction {
            name: func.name.clone(),
            params: hir_params,
            return_type: ret_type,
            body: hir_body,
            local_symbols: local_syms,
            span: func.span,
        })
    }

    fn block_returns(&self, body: &[HirStmt]) -> bool {
        body.iter().any(|stmt| self.stmt_returns(stmt))
    }

    fn stmt_returns(&self, stmt: &HirStmt) -> bool {
        match stmt {
            HirStmt::Return { .. } => true,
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
                    None => Type::Unknown,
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
                    name: name.clone(),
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

                match &target_expr {
                    HirExpr::Identifier(name, _, target_span) => {
                        if let Some(sym) = self.lookup(name) {
                            if !sym.mutable {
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
                            if let Some(sym) = self.lookup(name) {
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
                            if let Some(sym) = self.lookup(name) {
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
                        } else {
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
                Some(HirStmt::Return {
                    value: hir_val,
                    span: *span,
                })
            }
            Stmt::Break { span } => {
                if self.loop_depth == 0 {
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
                if self.loop_depth == 0 {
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
                    if let Some(hir_stmt) = self.analyse_stmt(stmt) {
                        hir_then.push(hir_stmt);
                    }
                }
                self.exit_scope();

                self.enter_scope();
                let mut hir_else = vec![];
                for stmt in else_body {
                    if let Some(hir_stmt) = self.analyse_stmt(stmt) {
                        hir_else.push(hir_stmt);
                    }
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
                        "match subject must be an enum",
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
                        if let Some(hir_stmt) = self.analyse_stmt(stmt) {
                            hir_body.push(hir_stmt);
                        }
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
                    if let Some(hir_stmt) = self.analyse_stmt(stmt) {
                        hir_body.push(hir_stmt);
                    }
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
                    if let Some(hir_stmt) = self.analyse_stmt(stmt) {
                        hir_body.push(hir_stmt);
                    }
                }
                self.exit_scope();
                self.loop_depth -= 1;
                Some(HirStmt::ForIn {
                    key_name: key_name.clone(),
                    value_name: value_name.clone(),
                    iterable: hir_iterable,
                    body: hir_body,
                    span: *span,
                })
            }
            Stmt::Expr(expr) => {
                let val_expr = self.analyse_expr(expr, None)?;
                Some(HirStmt::Expr(val_expr))
            }
        }
    }

    fn analyse_expr(&mut self, expr: &Expr, expected_ty: Option<&Type>) -> Option<HirExpr> {
        match expr {
            Expr::Identifier(name, span) => match self.lookup(name) {
                Some(sym) => Some(HirExpr::Identifier(name.clone(), sym.ty.clone(), *span)),
                None => {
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
                        Some(Type::Struct(struct_name)) => self
                            .struct_defs
                            .get(struct_name)
                            .and_then(|decl| decl.fields.iter().find(|field| field.name == *key))
                            .map(|field| self.resolve_known_type_name(&field.ty.name)),
                        _ => None,
                    };
                    let hir_value = self.analyse_expr(value, expected_field_ty.as_ref())?;
                    hir_items.push((key.clone(), hir_value));
                }
                if let Some(Type::Struct(struct_name)) = expected_ty {
                    if let Some(struct_decl) = self.struct_defs.get(struct_name).cloned() {
                        for field in &struct_decl.fields {
                            if !hir_items.iter().any(|(name, _)| name == &field.name) {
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
                let hir_object = self.analyse_expr(object, None)?;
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
                        if let Some(struct_decl) = self.struct_defs.get(struct_name) {
                            if let Some(field) = struct_decl
                                .fields
                                .iter()
                                .find(|field| field.name == *member)
                            {
                                self.resolve_known_type_name(&field.ty.name)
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
                let hir_object = self.analyse_expr(object, None)?;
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
                // Method-call desugaring support: `obj.method(x)` -> `method(obj, x)`.
                if let Expr::MemberAccess { object, member, .. } = callee.as_ref() {
                    let hir_object = self.analyse_expr(object, None)?;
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

                let hir_callee = self.analyse_expr(callee, None)?;
                let mut hir_args = vec![];

                if let HirExpr::Identifier(name, _, _) = &hir_callee {
                    if let Some(intrinsic_call) =
                        self.analyse_builtin_call(name, &hir_callee, args, *span)
                    {
                        return Some(intrinsic_call);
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
                                if let Some(hir_arg) = self.analyse_expr(arg, Some(expected)) {
                                    if !expected.is_compatible(hir_arg.ty()) {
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
                let hir_operand = self.analyse_expr(operand, expected_ty)?;
                let operand_ty = hir_operand.ty().clone();
                match op {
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
                let hir_left = self.analyse_expr(left, expected_ty)?;
                let expected_right_ty = if hir_left.ty() != &Type::Error {
                    Some(hir_left.ty())
                } else {
                    expected_ty
                };
                let hir_right = self.analyse_expr(right, expected_right_ty)?;

                let (hir_op, ret_ty) = match op {
                    BinaryOp::Add => {
                        let ty =
                            if hir_left.ty() == &Type::String && hir_right.ty() == &Type::String {
                                Type::String
                            } else if hir_left.ty() == &Type::Unknown
                                || hir_right.ty() == &Type::Unknown
                            {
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
                                        *span,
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
                                    *span,
                                ));
                                Type::Error
                            };
                        (HirBinaryOp::Add, ty)
                    }
                    BinaryOp::Subtract => {
                        let ty = if hir_left.ty() == &Type::Unknown
                            || hir_right.ty() == &Type::Unknown
                        {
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
                                *span,
                            ));
                            Type::Error
                        };
                        (HirBinaryOp::Subtract, ty)
                    }
                    BinaryOp::Multiply => {
                        let ty = if hir_left.ty() == &Type::Unknown
                            || hir_right.ty() == &Type::Unknown
                        {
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
                                *span,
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
                                *span,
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
                                *span,
                            ));
                            Type::Error
                        };
                        (HirBinaryOp::Remainder, ty)
                    }
                    BinaryOp::Divide => {
                        let ty = if hir_left.ty() == &Type::Unknown
                            || hir_right.ty() == &Type::Unknown
                        {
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
                                *span,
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
                                *span,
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
                    BinaryOp::Less
                    | BinaryOp::LessEqual
                    | BinaryOp::Greater
                    | BinaryOp::GreaterEqual => {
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
                                *span,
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
                                *span,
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
                    span: *span,
                })
            }
        }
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

fn is_framework_type_name(name: &str) -> bool {
    name == "map" || name == "bytes" || name.chars().next().map(char::is_uppercase).unwrap_or(false)
}

fn is_constructor_like_expr(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::Identifier(name, _) if name.chars().next().map(char::is_uppercase).unwrap_or(false)
    )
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
    fn test_match_subject_must_be_enum() {
        let src = "fn main() -> i32:\n    match 42:\n        _:\n            return 0\n";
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
}
