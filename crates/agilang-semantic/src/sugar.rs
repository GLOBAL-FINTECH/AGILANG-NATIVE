//! Calls with names and defaults, `match`, optional values, interfaces and the
//! short forms that the parser writes as calls named `@...`.

use super::*;
use agilang_ast::{DataVariant, MatchArm, Parameter};

fn word(text: impl Into<String>, span: Span) -> Expr {
    Expr::Identifier(text.into(), span)
}

fn member(object: Expr, name: impl Into<String>, span: Span) -> Expr {
    Expr::MemberAccess {
        object: Box::new(object),
        member: name.into(),
        span,
    }
}

fn call(function: Expr, args: Vec<Expr>, span: Span) -> Expr {
    Expr::Call {
        callee: Box::new(function),
        args,
        span,
    }
}

fn binary(left: Expr, op: BinaryOp, right: Expr, span: Span) -> Expr {
    Expr::Binary {
        left: Box::new(left),
        op,
        right: Box::new(right),
        span,
    }
}

fn is_null(expr: &Expr) -> bool {
    matches!(expr, Expr::Identifier(name, _) if name == "null")
}

/// What one `match` line asks for.
struct Arm {
    /// Nothing if the line takes everything.
    condition: Option<Expr>,
    names: Vec<(String, Expr)>,
    variants: Vec<String>,
}

impl Analyser {
    /// The type an expression would have, without keeping anything of it.
    pub(super) fn type_of(&mut self, expr: &Expr) -> Option<Type> {
        let reported = self.errors.len();
        let waiting = std::mem::take(&mut self.nested.before);
        let found = self.analyse_expr(expr, None);
        self.nested.before = waiting;
        self.errors.truncate(reported);
        found.map(|value| value.ty().clone())
    }

    fn sugar_error(&mut self, code: &'static str, message: impl Into<String>, span: Span) {
        self.errors.push(Diagnostic::error(code, message, span));
    }

    // ---- Arguments. ----

    /// The arguments in the order of the parameters, if the function has
    /// default values or `...`, or the call uses names.
    pub(super) fn arranged(
        &mut self,
        function: &str,
        skip: usize,
        args: &[Expr],
        span: Span,
    ) -> Option<Vec<Expr>> {
        let known = self
            .lookup(function)
            .is_some_and(|s| s.kind == SymbolKind::Function);
        if !known {
            return None;
        }
        let params = self.signatures.get(function)?.clone();
        self.arrange(&params, skip, args, span)
    }

    pub(super) fn arrange(
        &mut self,
        params: &[Parameter],
        skip: usize,
        args: &[Expr],
        span: Span,
    ) -> Option<Vec<Expr>> {
        let params = params.get(skip..)?;
        let special = params.iter().any(|p| p.rest || p.default.is_some())
            || args.iter().any(|a| matches!(a, Expr::Named(..)));
        if !special {
            return None;
        }
        let mut given: Vec<Option<Expr>> = vec![None; params.len()];
        let mut rest = vec![];
        let mut spread = None;
        let mut next = 0;
        for arg in args {
            match arg {
                Expr::Named(name, value, at) if name == "..." => {
                    if !rest.is_empty() || spread.is_some() || !params.iter().any(|p| p.rest) {
                        self.sugar_error(
                            "E2028",
                            "`...` passes a whole list to a `...` parameter, alone",
                            *at,
                        );
                    }
                    spread = Some(value.as_ref().clone());
                }
                Expr::Named(name, value, at) => {
                    let found = params.iter().position(|p| p.name == *name && !p.rest);
                    match found {
                        Some(i) if given[i].is_none() => given[i] = Some(value.as_ref().clone()),
                        Some(_) => {
                            self.sugar_error("E2028", format!("`{name}` is given twice"), *at)
                        }
                        None => self.sugar_error(
                            "E2028",
                            format!("no parameter is named `{name}`"),
                            *at,
                        ),
                    }
                }
                arg if params.get(next).is_some_and(|p| !p.rest) => {
                    if given[next].is_some() {
                        let name = &params[next].name;
                        self.sugar_error("E2028", format!("`{name}` is given twice"), arg.span());
                    }
                    given[next] = Some(arg.clone());
                    next += 1;
                }
                arg => rest.push(arg.clone()),
            }
        }
        if !rest.is_empty() && !params.iter().any(|p| p.rest) {
            self.sugar_error(
                "E2002",
                format!(
                    "argument count mismatch: function expects at most {} arguments, but {} were provided",
                    params.len(),
                    args.len()
                ),
                span,
            );
        }
        let mut out = vec![];
        for (param, given) in params.iter().zip(given) {
            out.push(match (given, &param.default) {
                (Some(value), _) => value,
                (None, _) if param.rest => match spread.take() {
                    Some(list) => list,
                    None => Expr::ListLiteral(std::mem::take(&mut rest), span),
                },
                (None, Some(value)) => value.clone(),
                (None, None) => {
                    self.sugar_error(
                        "E2002",
                        format!("the argument `{}` is missing", param.name),
                        span,
                    );
                    Expr::Identifier("null".into(), span)
                }
            });
        }
        Some(out)
    }

    // ---- Names that belong to a type. ----

    /// `Shape.Circle(2.0)`, `Option.None` and `Clock.now()` for a static
    /// function. Nothing for other values.
    pub(super) fn static_member(
        &mut self,
        object: &Expr,
        name: &str,
        args: Option<&[Expr]>,
        expected: Option<&Type>,
        span: Span,
    ) -> Option<Option<HirExpr>> {
        let Expr::Identifier(class, _) = object else {
            return None;
        };
        if self.lookup(class).is_some() {
            return None;
        }
        let open = self.templates.params_of(class).is_some();
        let function = if open {
            let function = format!("{class}__{name}");
            // `Option.None` takes its types from where the value goes.
            match expected.and_then(|ty| self.types_of(Some(ty), class).map(|_| ty)) {
                Some(Type::Struct(known)) => format!("{known}__{name}"),
                _ if self.templates.is_generic(&function) => function,
                _ => return None,
            }
        } else {
            match self.resolve_known_type_name(class) {
                Type::Struct(class) => format!("{class}__{name}"),
                _ => return None,
            }
        };
        let kind = self.available(&function).map(|s| s.kind);
        if kind.is_none() && !self.templates.is_generic(&function) {
            return None;
        }
        // Without `(...)` only a variant that holds nothing.
        let args = match args {
            Some(args) => args.to_vec(),
            None if self.signatures.get(&function).map_or(true, Vec::is_empty) => vec![],
            None => {
                self.sugar_error(
                    "E2030",
                    format!("`{name}` holds values: write `{class}.{name}(...)`"),
                    span,
                );
                return Some(None);
            }
        };
        let value = call(word(function, span), args, span);
        Some(self.analyse_expr(&value, expected))
    }

    // ---- Values that change to fit their place. ----

    fn kind_of(&self, ty: &Type) -> Option<&StructKind> {
        match ty {
            Type::Struct(name) => self.struct_defs.get(name).map(|d| &d.kind),
            _ => None,
        }
    }

    fn option_of(&self, ty: Option<&Type>) -> Option<Type> {
        self.types_of(ty, "Option").map(|mut types| types.remove(0))
    }

    /// Literals for a `T?`, which take the type `T`.
    pub(super) fn fitted(
        &mut self,
        expr: &Expr,
        expected: Option<&Type>,
    ) -> Option<Option<HirExpr>> {
        let inner = self.option_of(expected)?;
        let Some(Type::Struct(option)) = expected else {
            return None;
        };
        if is_null(expr) {
            return Some(self.known_call(&format!("{option}__None"), vec![], expr.span()));
        }
        let literal = match expr {
            Expr::Integer(..)
            | Expr::Float(..)
            | Expr::ListLiteral(..)
            | Expr::Lambda(..)
            | Expr::Binary { .. }
            | Expr::Unary { .. } => true,
            Expr::ObjectLiteral(..) => !self.is_constructing(expected),
            _ => false,
        };
        // The functions of the option itself fill its fields.
        if !literal || self.nested.function.starts_with(&format!("{option}__")) {
            return None;
        }
        let value = self.analyse_expr(expr, Some(&inner))?;
        Some(self.fit(value, expected))
    }

    /// Makes a `T?` of a `T`, and an interface of an object that has its
    /// methods.
    pub(super) fn fit(&mut self, value: HirExpr, expected: Option<&Type>) -> Option<HirExpr> {
        let Some(wanted @ Type::Struct(name)) = expected else {
            return Some(value);
        };
        let ty = value.ty().clone();
        let span = value.span();
        if &ty == wanted || matches!(ty, Type::Unknown | Type::Error | Type::Void) {
            return Some(value);
        }
        if let Some(inner) = self.option_of(expected) {
            let value = self.fit(value, Some(&inner))?;
            if inner.is_compatible(value.ty()) {
                return self.known_call(&format!("{name}__Some"), vec![value], span);
            }
            return Some(value);
        }
        if self.kind_of(wanted) != Some(&StructKind::Interface) {
            return Some(value);
        }
        let Type::Struct(class) = &ty else {
            return Some(value);
        };
        let missing: Vec<String> = self.struct_defs[name]
            .fields
            .iter()
            .map(|f| f.name.clone())
            .collect::<Vec<_>>()
            .into_iter()
            .filter(|method| {
                self.available(&format!("{class}__{method}")).is_none()
                    && !matches!(self.field_type(class, method), Some(Type::Function(_)))
            })
            .collect();
        if !missing.is_empty() {
            self.sugar_error(
                "E2031",
                format!(
                    "`{class}` is no `{name}`: it has no `{}`",
                    missing.join("`, `")
                ),
                span,
            );
            return Some(HirExpr::Identifier("<error>".into(), Type::Error, span));
        }
        let function = format!("agi_{class}_as_{name}");
        if self.lookup(&function).is_none() {
            let made = self.conversion(&function, class, name, span);
            self.templates.add_pending(made);
        }
        self.known_call(&function, vec![value], span)
    }

    /// A function that puts the methods of a new copy of the object into an
    /// interface value. They share this copy.
    fn conversion(&self, function: &str, class: &str, interface: &str, span: Span) -> Function {
        let to = |name: &str| TypeRef {
            name: name.into(),
            span,
        };
        let mut fields = vec![];
        for field in &self.struct_defs[interface].fields {
            let (types, result) = split_function_type(&field.ty.name).unwrap_or_default();
            let params: Vec<Parameter> = types
                .iter()
                .enumerate()
                .map(|(i, ty)| Parameter::new(format!("value_{i}"), Some(to(ty)), span))
                .collect();
            let args = params.iter().map(|p| word(&p.name, span)).collect();
            let object = member(word("agi_object", span), &field.name, span);
            let method = Function {
                name: String::new(),
                type_params: vec![],
                params,
                return_type: Some(to(result)),
                body: vec![Stmt::Return {
                    value: Some(call(object, args, span)),
                    span,
                }],
                span,
            };
            fields.push((field.name.clone(), Expr::Lambda(Box::new(method))));
        }
        Function {
            name: function.into(),
            type_params: vec![],
            params: vec![Parameter::new("agi_object", Some(to(class)), span)],
            return_type: Some(to(interface)),
            body: vec![Stmt::Return {
                value: Some(Expr::ObjectLiteral(fields, span)),
                span,
            }],
            span,
        }
    }

    pub(super) fn is_array_field(&self, place: &HirExpr) -> bool {
        match place {
            HirExpr::MemberAccess { object, member, .. } => match object.ty() {
                Type::Struct(name) => self
                    .struct_defs
                    .get(name)
                    .is_some_and(|d| d.fields.iter().any(|f| f.name == *member && f.count > 0)),
                _ => false,
            },
            _ => false,
        }
    }

    pub(super) fn declare_extern(&mut self, wanted: &agilang_ast::ExternDecl) {
        let function = &wanted.function;
        let mut params = vec![];
        for param in &function.params {
            let ty = param.ty.as_ref().map(|ty| self.resolve_type_ref(ty));
            params.push(ty.unwrap_or(Type::Error));
        }
        let ret = match &function.return_type {
            Some(ty) => self.resolve_type_ref(ty),
            None => Type::Void,
        };
        for ty in params.iter().chain([&ret]) {
            let good = ty.is_numeric()
                || matches!(ty, Type::Pointer(_) | Type::Bool | Type::Void | Type::Error);
            if !good {
                self.sugar_error(
                    "E2032",
                    format!("a C function works with numbers and pointers, not with `{ty}`"),
                    function.span,
                );
            }
        }
        let symbol = Symbol {
            name: function.name.clone(),
            kind: SymbolKind::Function,
            ty: Type::Function(FunctionType {
                params: params.clone(),
                ret: Box::new(ret.clone()),
            }),
            span: function.span,
            mutable: false,
        };
        self.scopes[0].symbols.insert(function.name.clone(), symbol);
        self.signatures
            .insert(function.name.clone(), function.params.clone());
        self.externs.push(agilang_ir::HirExtern {
            name: function.name.clone(),
            params,
            return_type: ret,
            library: wanted.library.clone(),
            span: function.span,
        });
    }

    // ---- Short forms. ----

    pub(super) fn short_form(
        &mut self,
        name: &str,
        args: &[Expr],
        expected: Option<&Type>,
        span: Span,
    ) -> Option<HirExpr> {
        match (name, args) {
            ("@if", [condition, yes, no]) => {
                let condition = self.analyse_expr(condition, Some(&Type::Bool))?;
                let guess = match expected {
                    None => self.guessed_list(yes),
                    known => known.cloned(),
                };
                let yes = self.analyse_expr(yes, guess.as_ref())?;
                let ty = yes.ty().clone();
                let no = self.analyse_expr(no, Some(&ty))?;
                if !ty.is_compatible(no.ty()) {
                    self.sugar_error(
                        "E2001",
                        format!(
                            "type mismatch: `{ty}` before `else`, `{}` after it",
                            no.ty()
                        ),
                        span,
                    );
                }
                Some(special("@if", vec![condition, yes, no], ty, span))
            }
            ("@list", [Expr::Lambda(work)]) => self.list_from(work, span),
            ("@slice", [object, from, to]) => {
                let guess = self.guessed_list(object);
                let value = self.analyse_expr(object, guess.as_ref())?;
                let parts = vec![from.clone(), to.clone()];
                match value.ty().clone() {
                    Type::String => self.text_method(&value, "slice", &parts, span)?,
                    Type::List(_) => {
                        let args = vec![object.clone(), from.clone(), to.clone()];
                        self.analyse_expr(&call(word("array_slice", span), args, span), None)
                    }
                    Type::Struct(class) => {
                        let method = format!("{class}__slice");
                        let Some(Type::Function(ft)) = self.available(&method).map(|s| s.ty) else {
                            self.sugar_error(
                                "E2015",
                                format!("class `{class}` has no method `slice`"),
                                span,
                            );
                            return None;
                        };
                        self.analyse_method_call(value, method, ft, &parts, span)
                    }
                    ty => {
                        self.sugar_error("E2001", format!("cannot take a part of `{ty}`"), span);
                        None
                    }
                }
            }
            ("@contains", [object, item]) => {
                let guess = self.guessed_list(object);
                let value = self.analyse_expr(object, guess.as_ref())?;
                let item_only = std::slice::from_ref(item);
                match value.ty().clone() {
                    Type::String => self.text_method(&value, "contains", item_only, span)?,
                    Type::List(_) => {
                        // These lists keep all numbers as decimals.
                        let mut item = self.analyse_expr(item, None)?;
                        if item.ty().is_integer() {
                            item = self.known_call("to_f64", vec![item], span)?;
                        }
                        if !item.ty().is_float() {
                            let message = format!("this list has no `{}`", item.ty());
                            self.sugar_error("E2001", message, span);
                        }
                        self.known_call("array_contains", vec![value, item], span)
                    }
                    Type::Struct(class) => {
                        let method = format!("{class}__contains");
                        let Some(Type::Function(ft)) = self.available(&method).map(|s| s.ty) else {
                            self.sugar_error(
                                "E2015",
                                format!("class `{class}` has no method `contains`"),
                                span,
                            );
                            return None;
                        };
                        self.analyse_method_call(value, method, ft, item_only, span)
                    }
                    ty => {
                        self.sugar_error("E2001", format!("cannot look inside `{ty}`"), span);
                        None
                    }
                }
            }
            ("@floor" | "@power", [left, right]) => {
                let same = binary(left.clone(), BinaryOp::Divide, right.clone(), span);
                let HirExpr::Binary {
                    left, right, ty, ..
                } = self.analyse_expr(&same, expected)?
                else {
                    return None;
                };
                let (whole, float) = match name {
                    "@floor" => ("floor_divide", "floor"),
                    _ => ("whole_power", "pow"),
                };
                match ty {
                    Type::I64 => self.known_call(whole, vec![*left, *right], span),
                    Type::F64 if name == "@power" => {
                        self.known_call(float, vec![*left, *right], span)
                    }
                    Type::F64 => {
                        let divided = HirExpr::Binary {
                            left,
                            op: HirBinaryOp::Divide,
                            right,
                            ty: Type::F64,
                            span,
                        };
                        self.known_call(float, vec![divided], span)
                    }
                    Type::Error => Some(HirExpr::Integer(0, Type::Error, span)),
                    ty => {
                        let sign = if name == "@floor" { "//" } else { "**" };
                        self.sugar_error(
                            "E2001",
                            format!("`{sign}` works with `i64` and `f64`, not `{ty}`"),
                            span,
                        );
                        None
                    }
                }
            }
            _ => None,
        }
    }

    /// `[x * 2 for x in xs]`: runs a function that fills a new list.
    fn list_from(&mut self, work: &Function, span: Span) -> Option<HirExpr> {
        /// Puts `line` in the place of the innermost statement.
        fn innermost(body: &mut [Stmt], line: &mut dyn FnMut(Expr) -> Stmt) {
            match body.first_mut() {
                Some(Stmt::ForIn { body, .. }) => innermost(body, line),
                Some(Stmt::If { then_body, .. }) => innermost(then_body, line),
                Some(stmt @ Stmt::Expr(_)) => {
                    if let Stmt::Expr(value) = stmt.clone() {
                        *stmt = line(value);
                    }
                }
                _ => {}
            }
        }
        // A trial finds the type of the elements.
        let mut trial = work.body.clone();
        innermost(&mut trial, &mut |value| Stmt::Let {
            name: "agi_element".into(),
            ty: None,
            value,
            mutable: true,
            span,
        });
        let reported = self.errors.len();
        let waiting = std::mem::take(&mut self.nested.before);
        let locals = self.current_local_symbols.len();
        self.enter_scope();
        for stmt in &trial {
            self.analyse_lines(stmt);
        }
        self.exit_scope();
        self.nested.before = waiting;
        let element = self.current_local_symbols[locals..]
            .iter()
            .rev()
            .find(|s| s.name == "agi_element")
            .map(|s| s.ty.clone());
        self.current_local_symbols.truncate(locals);
        let element = element.filter(|ty| !matches!(ty, Type::Unknown | Type::Error | Type::Void));
        let Some(element) = element else {
            if self.errors.len() == reported {
                self.sugar_error("E2033", "the type of these values is not clear", span);
            }
            return None;
        };
        self.errors.truncate(reported);
        let list = format!("List<{}>", generics::type_name(&element));
        let mut work = work.clone();
        work.return_type = Some(TypeRef {
            name: list.clone(),
            span,
        });
        innermost(&mut work.body, &mut |value| {
            let push = member(word("agi_list", span), "push", span);
            Stmt::Expr(call(push, vec![value], span))
        });
        work.body.insert(
            0,
            Stmt::Let {
                name: "agi_list".into(),
                ty: None,
                value: call(word(list, span), vec![], span),
                mutable: true,
                span,
            },
        );
        work.body.push(Stmt::Return {
            value: Some(word("agi_list", span)),
            span,
        });
        self.analyse_expr(&call(Expr::Lambda(Box::new(work)), vec![], span), None)
    }

    /// `x == null` for a `T?`.
    pub(super) fn null_test(
        &mut self,
        left: &Expr,
        op: BinaryOp,
        right: &Expr,
        span: Span,
    ) -> Option<Option<HirExpr>> {
        let value = match (is_null(left), is_null(right)) {
            (true, false) => right,
            (false, true) => left,
            _ => return None,
        };
        let ty = self.type_of(value)?;
        self.option_of(Some(&ty))?;
        let method = match op {
            BinaryOp::Equal => "is_none",
            BinaryOp::NotEqual => "is_some",
            _ => return None,
        };
        Some(self.analyse_expr(
            &call(member(value.clone(), method, span), vec![], span),
            None,
        ))
    }

    // ---- match. ----

    /// `match` as `if` and `elif`, unless it is about a plain enum.
    pub(super) fn match_lines(
        &mut self,
        subject: &Expr,
        arms: &[MatchArm],
        span: Span,
    ) -> Option<Vec<Stmt>> {
        let ty = self.type_of(subject)?;
        let simple = arms.iter().all(|arm| {
            arm.guard.is_none()
                && matches!(
                    arm.pattern,
                    MatchPattern::EnumVariant { .. } | MatchPattern::Wildcard { .. }
                )
        });
        let shapes = match self.kind_of(&ty) {
            Some(StructKind::Variants(shapes)) => Some(shapes.clone()),
            _ => None,
        };
        let known = matches!(ty, Type::Enum(_) | Type::String | Type::Bool)
            || ty.is_numeric()
            || shapes.is_some();
        if !known || simple && matches!(ty, Type::Enum(_)) {
            return None;
        }
        let all: Vec<String> = match (&ty, &shapes) {
            (_, Some(shapes)) => shapes.iter().map(|v| v.name.clone()).collect(),
            (Type::Enum(name), _) => self.enum_defs[name]
                .variants
                .iter()
                .map(|v| v.name.clone())
                .collect(),
            (Type::Bool, _) => vec!["true".into(), "false".into()],
            _ => vec![],
        };
        let whole = format!("agi_match_{}", self.nested.number());
        let mut seen: Vec<String> = vec![];
        let mut lines = vec![];
        let mut closed = false;
        for arm in arms {
            if closed {
                self.sugar_error("E2206", "unreachable match arm", arm.pattern.span());
                break;
            }
            let shapes = shapes.as_deref().unwrap_or(&[]);
            let Some(mut wanted) = self.pattern(&arm.pattern, &whole, &ty, shapes) else {
                return Some(vec![]);
            };
            if let Some(guard) = &arm.guard {
                let mut guard = guard.clone();
                // The names of the pattern stand for what they name.
                agilang_ast::visit::visit_expr(
                    &mut guard,
                    &mut |e| {
                        let Expr::Identifier(name, _) = e else {
                            return;
                        };
                        if let Some((_, value)) = wanted.names.iter().find(|(n, _)| n == name) {
                            *e = value.clone();
                        }
                    },
                    &mut |_| {},
                );
                wanted.condition = Some(match wanted.condition {
                    Some(before) => binary(before, BinaryOp::And, guard, arm.span),
                    None => guard,
                });
            } else {
                for variant in &wanted.variants {
                    if seen.contains(variant) {
                        self.sugar_error("E2204", "duplicate match arm", arm.pattern.span());
                    }
                    seen.push(variant.clone());
                }
                let complete = !all.is_empty() && all.iter().all(|v| seen.contains(v));
                closed = wanted.condition.is_none() || complete;
            }
            lines.push((wanted, arm));
        }
        if !closed && !all.is_empty() {
            let missing: Vec<String> = all.into_iter().filter(|v| !seen.contains(v)).collect();
            self.sugar_error(
                "E2205",
                format!(
                    "non-exhaustive match for `{ty}`; missing {}",
                    missing.join(", ")
                ),
                span,
            );
        }
        let mut chain: Vec<Stmt> = vec![];
        let last = lines.len();
        for (i, (wanted, arm)) in lines.into_iter().enumerate().rev() {
            let mut body: Vec<Stmt> = wanted
                .names
                .into_iter()
                .map(|(name, value)| Stmt::Let {
                    name,
                    ty: None,
                    value,
                    mutable: true,
                    span: arm.span,
                })
                .collect();
            body.extend(arm.body.iter().cloned());
            if closed && i + 1 == last && last > 1 {
                chain = body;
                continue;
            }
            chain = vec![Stmt::If {
                condition: wanted.condition.unwrap_or(Expr::Bool(true, arm.span)),
                then_body: body,
                else_body: chain,
                span: arm.span,
            }];
        }
        chain.insert(
            0,
            Stmt::Let {
                name: whole,
                ty: None,
                value: subject.clone(),
                mutable: true,
                span,
            },
        );
        Some(chain)
    }

    fn pattern(
        &mut self,
        pattern: &MatchPattern,
        whole: &str,
        ty: &Type,
        shapes: &[DataVariant],
    ) -> Option<Arm> {
        let span = pattern.span();
        let subject = || word(whole, span);
        match pattern {
            MatchPattern::Wildcard { .. } => Some(Arm {
                condition: None,
                names: vec![],
                variants: vec![],
            }),
            MatchPattern::Value(value) => {
                let variants = match value {
                    Expr::Bool(value, _) => vec![value.to_string()],
                    _ => vec![],
                };
                Some(Arm {
                    condition: Some(binary(subject(), BinaryOp::Equal, value.clone(), span)),
                    names: vec![],
                    variants,
                })
            }
            MatchPattern::Any(patterns) => {
                let mut whole_arm: Option<Arm> = None;
                for pattern in patterns {
                    let next = self.pattern(pattern, whole, ty, shapes)?;
                    if !next.names.is_empty() {
                        self.sugar_error(
                            "E2208",
                            "patterns with `|` cannot name values; use `_`",
                            pattern.span(),
                        );
                    }
                    whole_arm = Some(match whole_arm {
                        None => next,
                        Some(mut arm) => {
                            arm.condition = match (arm.condition, next.condition) {
                                (Some(a), Some(b)) => Some(binary(a, BinaryOp::Or, b, span)),
                                _ => None,
                            };
                            arm.variants.extend(next.variants);
                            arm
                        }
                    });
                }
                whole_arm
            }
            MatchPattern::EnumVariant {
                enum_name, variant, ..
            }
            | MatchPattern::Data {
                enum_name, variant, ..
            } => {
                let of = match ty {
                    Type::Struct(name) => self.templates.base_of(name),
                    other => other.to_string(),
                };
                let names = match pattern {
                    MatchPattern::Data { names, .. } => Some(names.as_slice()),
                    _ => None,
                };
                let plain = Expr::MemberAccess {
                    object: Box::new(word(enum_name, span)),
                    member: variant.clone(),
                    span,
                };
                if matches!(ty, Type::Enum(_)) && names.is_none() {
                    return Some(Arm {
                        condition: Some(binary(subject(), BinaryOp::Equal, plain, span)),
                        names: vec![],
                        variants: vec![variant.clone()],
                    });
                }
                if !matches!(ty, Type::Enum(_)) && shapes.is_empty() {
                    let message = format!("match subject must be an enum here, not `{of}`");
                    self.sugar_error("E2201", message, span);
                    return None;
                }
                if *enum_name != of {
                    self.sugar_error(
                        "E2203",
                        format!("pattern belongs to enum `{enum_name}`, expected `{of}`"),
                        span,
                    );
                    return None;
                }
                let Some((tag, shape)) =
                    shapes.iter().enumerate().find(|(_, v)| v.name == *variant)
                else {
                    self.sugar_error(
                        "E2202",
                        format!("unknown enum variant `{variant}` for `{enum_name}`"),
                        span,
                    );
                    return None;
                };
                if names.is_some_and(|names| names.len() != shape.boxed.len()) {
                    self.sugar_error(
                        "E2209",
                        format!("`{variant}` holds {} values", shape.boxed.len()),
                        span,
                    );
                    return None;
                }
                let mut found = vec![];
                for (i, name) in names.unwrap_or(&[]).iter().enumerate() {
                    if name == "_" {
                        continue;
                    }
                    let mut value = member(subject(), format!("{variant}_{i}"), span);
                    if shape.boxed[i] {
                        value = Expr::Index {
                            object: Box::new(value),
                            index: Box::new(Expr::Integer(0, span)),
                            span,
                        };
                    }
                    found.push((name.clone(), value));
                }
                let tag = Expr::Integer(tag as i64, span);
                let own = member(subject(), "agi_tag", span);
                Some(Arm {
                    condition: Some(binary(own, BinaryOp::Equal, tag, span)),
                    names: found,
                    variants: vec![variant.clone()],
                })
            }
        }
    }
}
