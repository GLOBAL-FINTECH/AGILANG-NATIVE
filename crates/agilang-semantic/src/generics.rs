//! Generic classes, structs and functions. Every use with other types is
//! checked and compiled as code of its own: `List<string>` becomes the class
//! `List_of_string`.
//!
//! The standard module that needs no import, the prelude, takes the same way:
//! its functions are checked and compiled only where a program uses them.

use super::*;

#[derive(Default)]
pub(super) struct Templates {
    prelude: Option<Program>,
    structs: HashMap<String, StructDecl>,
    enums: HashMap<String, EnumDecl>,
    globals: HashMap<String, Stmt>,
    generic: HashMap<String, Function>,
    /// Functions with known types that nothing has used yet.
    pending: HashMap<String, Function>,
    /// Used functions whose bodies are still to be checked.
    pub wanted: Vec<Function>,
    /// Struct types made here, by name.
    pub made: Vec<String>,
    pub made_enums: Vec<String>,
    pub made_globals: Vec<agilang_ir::HirGlobal>,
    instances: HashMap<String, (String, Vec<Type>)>,
}

impl Templates {
    pub fn is_generic(&self, name: &str) -> bool {
        self.generic.contains_key(name)
    }

    /// `T` for `List`, or nothing for names without type parameters.
    pub fn params_of(&self, name: &str) -> Option<String> {
        let decl = self.structs.get(name)?;
        (!decl.type_params.is_empty()).then(|| decl.type_params.join(", "))
    }
}

/// Values of variables outside functions that need code to make them.
pub(super) fn made_at_start(value: &Expr) -> bool {
    matches!(
        value,
        Expr::Call { .. } | Expr::ListLiteral(..) | Expr::ObjectLiteral(..)
    )
}

/// Splits `string,Map<i64,f64>` at its outer commas.
fn split_types(names: &str) -> Vec<&str> {
    let (mut depth, mut start, mut parts) = (0, 0, vec![]);
    let bytes = names.as_bytes();
    for (i, &byte) in bytes.iter().enumerate() {
        match byte {
            b'<' | b'(' => depth += 1,
            b'>' if i > 0 && bytes[i - 1] == b'-' => {}
            b'>' | b')' => depth -= 1,
            b',' if depth == 0 => {
                parts.push(&names[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&names[start..]);
    parts
}

/// `List<string>` as `List` and `[string]`.
fn split_generic(name: &str) -> Option<(&str, Vec<&str>)> {
    let (base, rest) = name.split_once('<')?;
    let good = !base.is_empty() && base.bytes().all(|b| b == b'_' || b.is_ascii_alphanumeric());
    good.then_some(())?;
    Some((base, split_types(rest.strip_suffix('>')?)))
}

/// The type as it is written in a program.
pub(super) fn type_name(ty: &Type) -> String {
    match ty {
        Type::Function(ft) => {
            let params: Vec<String> = ft.params.iter().map(type_name).collect();
            format!("fn({})->{}", params.join(","), type_name(&ft.ret))
        }
        Type::Pointer(inner) if **inner != Type::Unknown => format!("ptr<{}>", type_name(inner)),
        Type::List(inner) if **inner != Type::Unknown => format!("array<{}>", type_name(inner)),
        Type::List(_) => "array".into(),
        other => other.to_string(),
    }
}

fn instance_name(base: &str, types: &[Type]) -> String {
    let parts: Vec<String> = types
        .iter()
        .map(|ty| {
            let words: Vec<String> = type_name(ty)
                .split(|c: char| c != '_' && !c.is_ascii_alphanumeric())
                .filter(|w| !w.is_empty())
                .map(String::from)
                .collect();
            words.join("_")
        })
        .collect();
    format!("{base}_of_{}", parts.join("_and_"))
}

type Bound = HashMap<String, String>;

/// Puts types in the place of `T` and the like.
fn fill(name: &str, bound: &Bound) -> String {
    let mut out = String::new();
    let mut word = String::new();
    for c in name.chars().chain(['\0']) {
        if c == '_' || c.is_ascii_alphanumeric() {
            word.push(c);
            continue;
        }
        out.push_str(bound.get(&word).unwrap_or(&word));
        word.clear();
        if c != '\0' {
            out.push(c);
        }
    }
    out
}

fn fill_function(function: &Function, name: String, bound: &Bound) -> Function {
    let mut function = function.clone();
    function.name = name;
    function.type_params.retain(|p| !bound.contains_key(p));
    fill_parts(&mut function, bound);
    function
}

fn fill_parts(function: &mut Function, bound: &Bound) {
    for param in &mut function.params {
        if let Some(ty) = &mut param.ty {
            ty.name = fill(&ty.name, bound);
        }
    }
    if let Some(ty) = &mut function.return_type {
        ty.name = fill(&ty.name, bound);
    }
    let mut change = |expr: &mut Expr| match expr {
        Expr::Identifier(name, _) if bound.contains_key(name) || name.contains('<') => {
            *name = fill(name, bound);
        }
        Expr::Lambda(function) => {
            for param in &mut function.params {
                if let Some(ty) = &mut param.ty {
                    ty.name = fill(&ty.name, bound);
                }
            }
            if let Some(ty) = &mut function.return_type {
                ty.name = fill(&ty.name, bound);
            }
        }
        _ => {}
    };
    let mut change_type = |ty: &mut TypeRef| ty.name = fill(&ty.name, bound);
    closures::visit_block(&mut function.body, &mut change, &mut change_type);
}

impl Analyser {
    /// Code that programs can use without importing it.
    pub fn with_prelude(mut self, prelude: Program) -> Self {
        self.templates.prelude = Some(prelude);
        self
    }

    /// Sets generic code aside and returns the rest of the program.
    pub(super) fn take_templates(&mut self, program: &Program) -> Program {
        let mut program = program.clone();
        if let Some(prelude) = self.templates.prelude.take() {
            let own_type = |name: &str| {
                program.structs.iter().any(|s| s.name == name)
                    || program.enums.iter().any(|e| e.name == name)
                    || program.aliases.iter().any(|a| a.name == name)
            };
            let replaced: Vec<String> = prelude
                .structs
                .iter()
                .filter(|s| own_type(&s.name))
                .map(|s| s.name.clone())
                .collect();
            let replaces = |name: &String| replaced.contains(name);
            for decl in prelude.structs {
                if !replaces(&decl.name) {
                    self.templates.structs.insert(decl.name.clone(), decl);
                }
            }
            for decl in prelude.enums {
                if !own_type(&decl.name) {
                    self.templates.enums.insert(decl.name.clone(), decl);
                }
            }
            for global in prelude.globals {
                if let Stmt::Let { name, .. } = &global {
                    self.templates.globals.insert(name.clone(), global);
                }
            }
            for function in prelude.functions {
                let class = function.name.split_once("__").map(|(c, _)| c.to_string());
                if class.is_some_and(|c| replaces(&c))
                    || program.functions.iter().any(|f| f.name == function.name)
                {
                    continue;
                }
                self.add_template(function);
            }
        }
        for decl in std::mem::take(&mut program.structs) {
            if decl.type_params.is_empty() {
                program.structs.push(decl);
            } else {
                self.templates.structs.insert(decl.name.clone(), decl);
            }
        }
        for function in std::mem::take(&mut program.functions) {
            if function.type_params.is_empty() {
                program.functions.push(function);
            } else {
                self.templates
                    .generic
                    .insert(function.name.clone(), function);
            }
        }
        program
    }

    fn add_template(&mut self, function: Function) {
        let to = match function.type_params.is_empty() {
            true => &mut self.templates.pending,
            false => &mut self.templates.generic,
        };
        to.insert(function.name.clone(), function);
    }

    /// The type behind `List<string>`, and behind names of the prelude.
    pub(super) fn instance_named(&mut self, name: &str, trail: &mut Vec<String>) -> Option<Type> {
        if self.struct_defs.contains_key(name) || self.enum_defs.contains_key(name) {
            return None;
        }
        if let Some(decl) = self.templates.enums.remove(name) {
            self.enum_defs.insert(name.to_string(), decl);
            self.templates.made_enums.push(name.to_string());
            return Some(Type::Enum(name.to_string()));
        }
        let (base, names) = match split_generic(name) {
            Some(parts) => parts,
            None => (name, vec![]),
        };
        let decl = self.templates.structs.get(base)?;
        if decl.type_params.len() != names.len() {
            return Some(Type::Unknown);
        }
        let mut types = vec![];
        for name in names {
            match self.resolve_known_type_name_inner(name, trail) {
                Type::Unknown | Type::Void => return Some(Type::Unknown),
                ty => types.push(ty),
            }
        }
        Some(self.instance(base, types))
    }

    fn instance(&mut self, base: &str, types: Vec<Type>) -> Type {
        let name = match types.is_empty() {
            true => base.to_string(),
            false => instance_name(base, &types),
        };
        if self.struct_defs.contains_key(&name) {
            return Type::Struct(name);
        }
        let mut decl = self.templates.structs[base].clone();
        let bound: Bound = std::mem::take(&mut decl.type_params)
            .into_iter()
            .zip(types.iter().map(type_name))
            .collect();
        decl.name = name.clone();
        for field in &mut decl.fields {
            field.ty.name = fill(&field.ty.name, &bound);
        }
        self.struct_defs.insert(name.clone(), decl);
        self.templates.made.push(name.clone());
        if !types.is_empty() {
            let prefix = format!("{base}__");
            let methods: Vec<Function> = self
                .templates
                .generic
                .values()
                .filter(|f| f.name.starts_with(&prefix))
                .map(|f| {
                    let method = format!("{name}__{}", &f.name[prefix.len()..]);
                    fill_function(f, method, &bound)
                })
                .collect();
            for method in methods {
                self.add_template(method);
            }
        }
        self.templates
            .instances
            .insert(name.clone(), (base.to_string(), types));
        Type::Struct(name)
    }

    pub(super) fn is_instance_of(&self, ty: Option<&Type>, base: &str) -> bool {
        self.types_of(ty, base).is_some()
    }

    /// `[string]` for `List<string>`.
    pub(super) fn types_of(&self, ty: Option<&Type>, base: &str) -> Option<Vec<Type>> {
        let Some(Type::Struct(name)) = ty else {
            return None;
        };
        let (of, types) = self.templates.instances.get(name)?;
        (of == base).then(|| types.clone())
    }

    /// The symbol, bringing in generic or standard code that has the name.
    pub(super) fn available(&mut self, name: &str) -> Option<Symbol> {
        if let Some(symbol) = self.lookup(name) {
            return Some(symbol.clone());
        }
        if let Some(global) = self.templates.globals.remove(name) {
            let global = self.analyse_global(&global)?;
            self.templates.made_globals.push(global);
            return self.lookup(name).cloned();
        }
        let function = self.templates.pending.remove(name)?;
        let mut params = vec![];
        for param in &function.params {
            params.push(match &param.ty {
                Some(ty) => self.resolve_type_ref(ty),
                None => Type::Unknown,
            });
        }
        let ret = match &function.return_type {
            Some(ty) => self.resolve_type_ref(ty),
            None => Type::Void,
        };
        let symbol = Symbol {
            name: name.to_string(),
            kind: SymbolKind::Function,
            ty: Type::Function(FunctionType {
                params,
                ret: Box::new(ret),
            }),
            span: function.span,
            mutable: false,
        };
        self.scopes[0].insert(symbol.clone()).ok();
        self.templates.wanted.push(function);
        Some(symbol)
    }

    /// Learns the types behind `T` by comparing a declared type with a real one.
    fn unify(&self, pattern: &str, ty: &Type, params: &[String], bound: &mut Bound) {
        if matches!(ty, Type::Unknown | Type::Error | Type::Void) {
            return;
        }
        if params.iter().any(|p| p == pattern) {
            bound
                .entry(pattern.to_string())
                .or_insert_with(|| type_name(ty));
            return;
        }
        if let (Some((names, ret)), Type::Function(ft)) = (split_function_type(pattern), ty) {
            for (name, ty) in names.iter().zip(&ft.params) {
                self.unify(name, ty, params, bound);
            }
            self.unify(ret, &ft.ret, params, bound);
            return;
        }
        let Some((base, names)) = split_generic(pattern) else {
            return;
        };
        match ty {
            Type::Pointer(inner) if base == "ptr" => self.unify(names[0], inner, params, bound),
            Type::List(inner) if base == "array" => self.unify(names[0], inner, params, bound),
            Type::Struct(_) => {
                for (name, ty) in names
                    .iter()
                    .zip(self.types_of(Some(ty), base).iter().flatten())
                {
                    self.unify(name, ty, params, bound);
                }
            }
            _ => {}
        }
    }

    /// The type once every parameter in it is known. The parts of a function
    /// type that are still open become `Unknown`.
    fn filled_type(&mut self, pattern: &str, params: &[String], bound: &Bound) -> Option<Type> {
        let open: Bound = params
            .iter()
            .filter(|p| !bound.contains_key(*p))
            .map(|p| (p.clone(), "\u{1}".to_string()))
            .collect();
        let name = fill(&fill(pattern, bound), &open);
        if !name.contains('\u{1}') {
            return Some(self.resolve_known_type_name(&name));
        }
        let (names, ret) = split_function_type(&name)?;
        let mut part = |name: &str| match name.contains('\u{1}') {
            true => Type::Unknown,
            false => self.resolve_known_type_name(name),
        };
        Some(Type::Function(FunctionType {
            params: names.iter().map(|n| part(n)).collect(),
            ret: Box::new(part(ret)),
        }))
    }

    /// `List<string>()`, `Box(5)` and `largest(a, b)`. Nothing for other names.
    pub(super) fn generic_call(
        &mut self,
        name: &str,
        args: &[Expr],
        expected: Option<&Type>,
        span: Span,
    ) -> Option<Option<HirExpr>> {
        if let Some((base, names)) = split_generic(name) {
            if let Some(template) = self.templates.generic.get(base).cloned() {
                if template.type_params.len() != names.len() {
                    self.generic_error(
                        format!("`{base}` takes {} types", template.type_params.len()),
                        span,
                    );
                    return Some(None);
                }
                let mut bound = Bound::new();
                for (param, name) in template.type_params.iter().zip(names) {
                    let ty = self.resolve_known_type_name(name);
                    bound.insert(param.clone(), type_name(&ty));
                }
                return Some(self.call_template(template, bound, None, args, None, span));
            }
            let place = TypeRef {
                name: name.to_string(),
                span,
            };
            let Type::Struct(class) = self.resolve_type_ref(&place) else {
                return Some(None);
            };
            return Some(self.call_by_name(&format!("{class}__new"), args, expected, span));
        }
        let template = match self.templates.params_of(name) {
            Some(_) => self.templates.generic.get(&format!("{name}__new")),
            None => self.templates.generic.get(name),
        };
        let template = template.cloned()?;
        Some(self.call_template(template, Bound::new(), None, args, expected, span))
    }

    fn call_by_name(
        &mut self,
        name: &str,
        args: &[Expr],
        expected: Option<&Type>,
        span: Span,
    ) -> Option<HirExpr> {
        let call = Expr::Call {
            callee: Box::new(Expr::Identifier(name.to_string(), span)),
            args: args.to_vec(),
            span,
        };
        self.analyse_expr(&call, expected)
    }

    /// `xs.map(f)`, whose result type depends on `f`.
    pub(super) fn generic_method(
        &mut self,
        object: HirExpr,
        method: &str,
        args: &[Expr],
        span: Span,
    ) -> Option<HirExpr> {
        let template = self.templates.generic.get(method).cloned()?;
        self.call_template(template, Bound::new(), Some(object), args, None, span)
    }

    fn generic_error(&mut self, message: String, span: Span) {
        self.errors.push(Diagnostic::error("E2022", message, span));
    }

    fn call_template(
        &mut self,
        template: Function,
        mut bound: Bound,
        object: Option<HirExpr>,
        args: &[Expr],
        expected: Option<&Type>,
        span: Span,
    ) -> Option<HirExpr> {
        let params = template.type_params.clone();
        let patterns: Vec<String> = template
            .params
            .iter()
            .skip(object.iter().len())
            .map(|p| p.ty.as_ref().map_or("?".into(), |ty| ty.name.clone()))
            .collect();
        if patterns.len() != args.len() {
            self.errors.push(Diagnostic::error(
                "E2002",
                format!(
                    "argument count mismatch: {} arguments are needed, but {} were provided",
                    patterns.len(),
                    args.len()
                ),
                span,
            ));
            return Some(HirExpr::Identifier("<error>".into(), Type::Error, span));
        }
        if let (Some(ty), Some(ret)) = (expected, &template.return_type) {
            self.unify(&ret.name, ty, &params, &mut bound);
        }
        let mut values: Vec<HirExpr> = object.into_iter().collect();
        for (pattern, arg) in patterns.iter().zip(args) {
            let wanted = self.filled_type(pattern, &params, &bound);
            let guess = match wanted {
                None => self.guessed_list(arg),
                known => known,
            };
            let value = self.analyse_expr(arg, guess.as_ref())?;
            self.unify(pattern, value.ty(), &params, &mut bound);
            let wanted = self.filled_type(pattern, &params, &bound);
            if let Some(wanted) = wanted.filter(|w| !w.is_compatible(value.ty())) {
                self.errors.push(Diagnostic::error(
                    "E2003",
                    format!(
                        "argument type mismatch: expected `{wanted}`, found `{}`",
                        value.ty()
                    ),
                    arg.span(),
                ));
            }
            values.push(value);
        }
        if let Some(open) = params.iter().find(|p| !bound.contains_key(*p)) {
            self.generic_error(
                format!("the type `{open}` is not clear here; write it, as in `List<string>()`"),
                span,
            );
            return Some(HirExpr::Identifier("<error>".into(), Type::Error, span));
        }
        let types: Vec<Type> = params
            .iter()
            .map(|p| self.resolve_known_type_name(&bound[p].clone()))
            .collect();
        let class = template.name.strip_suffix("__new");
        let name = match class.filter(|c| self.templates.structs.contains_key(*c)) {
            Some(class) => match self.instance(class, types) {
                Type::Struct(name) => format!("{name}__new"),
                _ => return None,
            },
            None => {
                let name = instance_name(&template.name, &types);
                if self.lookup(&name).is_none() && !self.templates.pending.contains_key(&name) {
                    let function = fill_function(&template, name.clone(), &bound);
                    self.templates.pending.insert(name.clone(), function);
                }
                name
            }
        };
        self.known_call(&name, values, span)
    }
}
