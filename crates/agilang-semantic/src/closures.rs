//! Functions inside functions, and `try`.
//!
//! A variable that an inner function uses lives in a box of its own, so both
//! functions see every change to it. The inner function becomes a function of
//! the program with one more parameter, `agi_env`: the address of a block that
//! holds the function's own address and the boxes it uses. That address is
//! also what a variable of type `fn(...)` holds.
//!
//! The lines under `try` become an inner function too. The result of `@try`
//! tells how they ended: -1 after an error, else 0 or one of the numbers
//! below.

use super::*;
use std::collections::HashSet;

pub(super) const RETURN: i64 = 1;
pub(super) const BREAK: i64 = 2;
pub(super) const CONTINUE: i64 = 3;

#[derive(Default)]
pub(super) struct Nested {
    /// Unique names of the variables in each scope except the first, which
    /// are used in functions that contain others.
    pub names: Vec<HashMap<String, String>>,
    unique: bool,
    used: HashSet<String>,
    inner: Vec<Inner>,
    pub try_block: Option<TryBlock>,
    /// Inner functions and function values that belong to the program now.
    pub finished: Vec<HirFunction>,
    count: usize,
    /// Name of the function being checked.
    pub function: String,
    /// Statements that go before the one being checked.
    pub before: Vec<HirStmt>,
}

struct Inner {
    function: HirFunction,
    /// The lines of a `try` change the object itself, not a copy.
    is_try: bool,
}

#[derive(Clone)]
pub(super) struct TryBlock {
    outer_loop: bool,
    result: String,
    returns: bool,
    breaks: bool,
    continues: bool,
}

impl Nested {
    pub fn begin(&mut self, function: &str, unique: bool) {
        self.function = function.to_string();
        self.unique = unique;
        self.used.clear();
        self.inner.clear();
        self.try_block = None;
        self.before.clear();
    }

    pub fn in_outer_loop(&self) -> bool {
        self.try_block.as_ref().is_some_and(|t| t.outer_loop)
    }

    pub fn number(&mut self) -> usize {
        self.count += 1;
        self.count
    }
}

pub(super) fn has_nested(body: &[Stmt]) -> bool {
    let mut found = false;
    let mut body = body.to_vec();
    visit_block(
        &mut body,
        &mut |e| found |= matches!(e, Expr::Lambda(_)),
        &mut |_| {},
    );
    found || has_try(&body)
}

fn has_try(body: &[Stmt]) -> bool {
    body.iter().any(|stmt| match stmt {
        Stmt::Try { .. } => true,
        Stmt::If {
            then_body,
            else_body,
            ..
        } => has_try(then_body) || has_try(else_body),
        Stmt::Match { arms, .. } => arms.iter().any(|arm| has_try(&arm.body)),
        Stmt::While { body, .. } | Stmt::ForIn { body, .. } => has_try(body),
        _ => false,
    })
}

/// Visits all expressions and the types of variables.
pub(super) fn visit_block(
    body: &mut [Stmt],
    visit: &mut dyn FnMut(&mut Expr),
    types: &mut dyn FnMut(&mut TypeRef),
) {
    for stmt in body {
        match stmt {
            Stmt::Let { ty, value, .. } => {
                if let Some(ty) = ty {
                    types(ty);
                }
                visit_expr(value, visit, types);
            }
            Stmt::Expr(value) => visit_expr(value, visit, types),
            Stmt::Assign { target, value, .. } => {
                visit_expr(target, visit, types);
                visit_expr(value, visit, types);
            }
            Stmt::Return { value, .. } => {
                if let Some(value) = value {
                    visit_expr(value, visit, types);
                }
            }
            Stmt::If {
                condition,
                then_body,
                else_body,
                ..
            } => {
                visit_expr(condition, visit, types);
                visit_block(then_body, visit, types);
                visit_block(else_body, visit, types);
            }
            Stmt::Match { subject, arms, .. } => {
                visit_expr(subject, visit, types);
                for arm in arms {
                    visit_block(&mut arm.body, visit, types);
                }
            }
            Stmt::While {
                condition, body, ..
            } => {
                visit_expr(condition, visit, types);
                visit_block(body, visit, types);
            }
            Stmt::ForIn { iterable, body, .. } => {
                visit_expr(iterable, visit, types);
                visit_block(body, visit, types);
            }
            Stmt::Try {
                body,
                catch,
                finally,
                ..
            } => {
                visit_block(body, visit, types);
                if let Some((_, body)) = catch {
                    visit_block(body, visit, types);
                }
                visit_block(finally, visit, types);
            }
            Stmt::Break { .. } | Stmt::Continue { .. } => {}
        }
    }
}

fn visit_expr(
    expr: &mut Expr,
    visit: &mut dyn FnMut(&mut Expr),
    types: &mut dyn FnMut(&mut TypeRef),
) {
    visit(expr);
    match expr {
        Expr::Lambda(function) => visit_block(&mut function.body, visit, types),
        Expr::ListLiteral(items, _) => {
            items.iter_mut().for_each(|e| visit_expr(e, visit, types));
        }
        Expr::ObjectLiteral(items, _) => {
            items
                .iter_mut()
                .for_each(|(_, e)| visit_expr(e, visit, types));
        }
        Expr::MemberAccess { object, .. } => visit_expr(object, visit, types),
        Expr::Index { object, index, .. } => {
            visit_expr(object, visit, types);
            visit_expr(index, visit, types);
        }
        Expr::Call { callee, args, .. } => {
            visit_expr(callee, visit, types);
            args.iter_mut().for_each(|e| visit_expr(e, visit, types));
        }
        Expr::Binary { left, right, .. } => {
            visit_expr(left, visit, types);
            visit_expr(right, visit, types);
        }
        Expr::Unary { operand, .. } => visit_expr(operand, visit, types),
        _ => {}
    }
}

/// Visits an expression of the checked program, inner parts first.
fn visit_hir(expr: &mut HirExpr, visit: &mut dyn FnMut(&mut HirExpr)) {
    match expr {
        HirExpr::ListLiteral(items, _, _) => items.iter_mut().for_each(|e| visit_hir(e, visit)),
        HirExpr::ObjectLiteral(items, _, _) => {
            items.iter_mut().for_each(|(_, e)| visit_hir(e, visit));
        }
        HirExpr::MemberAccess { object, .. } => visit_hir(object, visit),
        HirExpr::Index { object, index, .. } => {
            visit_hir(object, visit);
            visit_hir(index, visit);
        }
        HirExpr::Call { args, .. } => args.iter_mut().for_each(|e| visit_hir(e, visit)),
        HirExpr::Binary { left, right, .. } => {
            visit_hir(left, visit);
            visit_hir(right, visit);
        }
        _ => {}
    }
    visit(expr);
}

fn visit_hir_block(
    body: &mut [HirStmt],
    visit: &mut dyn FnMut(&mut HirExpr),
    lines: &mut dyn FnMut(&mut HirStmt),
) {
    for stmt in body {
        match stmt {
            HirStmt::Let { value, .. } | HirStmt::Expr(value) => visit_hir(value, visit),
            HirStmt::Assign { target, value, .. } => {
                visit_hir(target, visit);
                visit_hir(value, visit);
            }
            HirStmt::Return { value, .. } => {
                if let Some(value) = value {
                    visit_hir(value, visit);
                }
            }
            HirStmt::If {
                condition,
                then_body,
                else_body,
                ..
            } => {
                visit_hir(condition, visit);
                visit_hir_block(then_body, visit, lines);
                visit_hir_block(else_body, visit, lines);
            }
            HirStmt::Match { subject, arms, .. } => {
                visit_hir(subject, visit);
                for arm in arms {
                    visit_hir_block(&mut arm.body, visit, lines);
                }
            }
            HirStmt::While {
                condition, body, ..
            } => {
                visit_hir(condition, visit);
                visit_hir_block(body, visit, lines);
            }
            HirStmt::ForIn { iterable, body, .. } => {
                visit_hir(iterable, visit);
                visit_hir_block(body, visit, lines);
            }
            HirStmt::Break { .. } | HirStmt::Continue { .. } => {}
        }
        lines(stmt);
    }
}

fn pointer_to(ty: &Type) -> Type {
    Type::Pointer(Box::new(ty.clone()))
}

fn box_name(name: &str) -> String {
    format!("{name}_box")
}

/// The box of a variable, as a pointer.
fn boxed(name: &str, ty: &Type, span: Span) -> HirExpr {
    HirExpr::Identifier(box_name(name), pointer_to(ty), span)
}

fn at(pointer: HirExpr, index: i64, ty: &Type, span: Span) -> HirExpr {
    HirExpr::Index {
        object: Box::new(pointer),
        index: Box::new(HirExpr::Integer(index, Type::I64, span)),
        ty: ty.clone(),
        span,
    }
}

fn make_box(name: &str, value: HirExpr, ty: &Type, span: Span) -> HirStmt {
    HirStmt::Let {
        name: box_name(name),
        ty: pointer_to(ty),
        value: special("@box", vec![value], pointer_to(ty), span),
        mutable: true,
        span,
    }
}

/// Number of the inner function that stands here.
fn inner_number(expr: &HirExpr) -> Option<usize> {
    match expr {
        HirExpr::Call { callee, args, .. } => match (callee.as_ref(), args.first()) {
            (HirExpr::Identifier(name, _, _), Some(HirExpr::Integer(id, _, _)))
                if name == "@inner" =>
            {
                Some(*id as usize)
            }
            _ => None,
        },
        _ => None,
    }
}

impl Analyser {
    pub(super) fn name_uniquely(&mut self, name: &str) {
        if !self.nested.unique || self.nested.names.is_empty() {
            return;
        }
        let mut unique = name.to_string();
        let mut number = 1;
        while self.nested.used.contains(&unique) || self.scopes[0].get(&unique).is_some() {
            number += 1;
            unique = format!("{name}_{number}");
        }
        self.nested.used.insert(unique.clone());
        self.nested
            .names
            .last_mut()
            .unwrap()
            .insert(name.to_string(), unique);
    }

    /// The name that the checked program uses for a variable.
    pub(super) fn hir_name(&self, name: &str) -> String {
        for (scope, names) in self.scopes[1..].iter().zip(&self.nested.names).rev() {
            if scope.get(name).is_some() {
                return names.get(name).cloned().unwrap_or_else(|| name.to_string());
            }
        }
        name.to_string()
    }

    /// The symbol behind a name of the checked program.
    pub(super) fn lookup_hir(&self, name: &str) -> Option<&Symbol> {
        if self.nested.unique {
            for (scope, names) in self.scopes[1..].iter().zip(&self.nested.names).rev() {
                if let Some((own, _)) = names.iter().find(|(_, unique)| *unique == name) {
                    return scope.get(own);
                }
            }
            return self.scopes[0].get(name);
        }
        self.lookup(name)
    }

    fn fresh_name(&mut self, start: &str) -> String {
        let name = format!("agi_{start}_{}", self.nested.number());
        self.nested.used.insert(name.clone());
        name
    }

    /// A function of the program used as a value: `let f = square`.
    pub(super) fn function_value(&mut self, name: &str, ty: Type, span: Span) -> HirExpr {
        let Type::Function(ft) = &ty else {
            return HirExpr::Identifier(name.into(), ty, span);
        };
        let wrapper = format!("agi_value_{name}");
        if self.scopes[0].get(&wrapper).is_none() {
            let symbol = Symbol {
                name: wrapper.clone(),
                kind: SymbolKind::Function,
                ty: ty.clone(),
                span,
                mutable: false,
            };
            self.scopes[0].insert(symbol).ok();
            let mut params: Vec<HirParameter> = ft
                .params
                .iter()
                .enumerate()
                .map(|(i, ty)| HirParameter {
                    name: format!("agi_{i}"),
                    ty: ty.clone(),
                    span,
                })
                .collect();
            let call = HirExpr::Call {
                callee: Box::new(HirExpr::Identifier(name.into(), ty.clone(), span)),
                args: params
                    .iter()
                    .map(|p| HirExpr::Identifier(p.name.clone(), p.ty.clone(), span))
                    .collect(),
                ty: ft.ret.as_ref().clone(),
                span,
            };
            params.push(environment(span));
            let line = match *ft.ret {
                Type::Void => HirStmt::Expr(call),
                _ => HirStmt::Return {
                    value: Some(call),
                    span,
                },
            };
            self.nested.finished.push(HirFunction {
                name: wrapper.clone(),
                params,
                return_type: ft.ret.as_ref().clone(),
                body: vec![line],
                local_symbols: vec![],
                span,
            });
        }
        let function = HirExpr::Identifier(wrapper, ty.clone(), span);
        special("@function", vec![function], ty, span)
    }

    pub(super) fn analyse_lambda(
        &mut self,
        function: &Function,
        expected: Option<&Type>,
    ) -> Option<HirExpr> {
        let span = function.span;
        let expected = match expected {
            Some(Type::Function(ft)) if ft.params.len() == function.params.len() => {
                Some(ft.clone())
            }
            _ => None,
        };
        let open = function.return_type.as_ref().is_some_and(|t| t.name == "?");
        let ret = match (&function.return_type, &expected) {
            (Some(_), Some(ft)) if open => ft.ret.as_ref().clone(),
            (Some(_), None) if open => Type::Unknown,
            (Some(ty), _) => self.resolve_type_ref(ty),
            (None, _) => Type::Void,
        };
        let kept = (
            std::mem::replace(&mut self.loop_depth, 0),
            self.nested.try_block.take(),
            self.current_return_type.replace(ret.clone()),
        );
        self.enter_scope();
        let mut params = vec![];
        for (i, param) in function.params.iter().enumerate() {
            let known = expected.as_ref().map(|ft| ft.params[i].clone());
            let ty = match (&param.ty, known) {
                (Some(ty), _) => self.resolve_type_ref(ty),
                (None, Some(ty)) if ty != Type::Unknown => ty,
                _ => {
                    self.errors.push(Diagnostic::error(
                        "E2023",
                        format!("`{0}` needs a type here: `{0}: i64`", param.name),
                        param.span,
                    ));
                    Type::Error
                }
            };
            self.declare(Symbol {
                name: param.name.clone(),
                kind: SymbolKind::Parameter,
                ty: ty.clone(),
                span: param.span,
                mutable: true,
            });
            params.push(HirParameter {
                name: self.hir_name(&param.name),
                ty,
                span: param.span,
            });
        }
        let mut body = vec![];
        // `fn(x) => print(x)` returns nothing, whatever the call returns.
        let only = match function.body.as_slice() {
            [Stmt::Return {
                value: Some(value), ..
            }] if open || ret == Type::Void => Some(value),
            _ => None,
        };
        let ret = match only {
            Some(value) => {
                let wanted = Some(&ret).filter(|ty| !matches!(ty, Type::Void | Type::Unknown));
                let value_hir = self.analyse_expr(value, wanted);
                let found = value_hir.as_ref().map_or(Type::Error, |v| v.ty().clone());
                let ret = match ret {
                    Type::Unknown => found.clone(),
                    ret => ret,
                };
                if ret != Type::Void && !ret.is_compatible(&found) {
                    self.errors.push(Diagnostic::error(
                        "E2006",
                        format!("type mismatch: expected return type `{ret}`, found `{found}`"),
                        value.span(),
                    ));
                }
                body.append(&mut self.nested.before);
                body.extend(value_hir.map(|value| match ret {
                    Type::Void => HirStmt::Expr(value),
                    _ => HirStmt::Return {
                        value: Some(value),
                        span,
                    },
                }));
                ret
            }
            None => {
                for stmt in &function.body {
                    body.extend(self.analyse_lines(stmt));
                }
                if !matches!(ret, Type::Void | Type::Error) && !self.block_returns(&body) {
                    self.errors.push(Diagnostic::error(
                        "E2008",
                        format!("missing return statement in function returning `{ret}`"),
                        span,
                    ));
                }
                ret
            }
        };
        self.exit_scope();
        (
            self.loop_depth,
            self.nested.try_block,
            self.current_return_type,
        ) = kept;
        let ty = Type::Function(FunctionType {
            params: params.iter().map(|p| p.ty.clone()).collect(),
            ret: Box::new(ret.clone()),
        });
        Some(self.add_inner(params, ret, body, false, ty, span))
    }

    fn add_inner(
        &mut self,
        params: Vec<HirParameter>,
        return_type: Type,
        body: Vec<HirStmt>,
        is_try: bool,
        ty: Type,
        span: Span,
    ) -> HirExpr {
        let number = self.nested.number();
        self.nested.inner.push(Inner {
            function: HirFunction {
                name: format!("agi_inner_{number}"),
                params,
                return_type,
                body,
                local_symbols: vec![],
                span,
            },
            is_try,
        });
        let id = self.nested.inner.len() as i64 - 1;
        special(
            "@inner",
            vec![HirExpr::Integer(id, Type::I64, span)],
            ty,
            span,
        )
    }

    // ---- try. ----

    pub(super) fn leave_try(&mut self, how: i64, span: Span) -> HirStmt {
        if let Some(block) = &mut self.nested.try_block {
            match how {
                RETURN => block.returns = true,
                BREAK => block.breaks = true,
                _ => block.continues = true,
            }
        }
        HirStmt::Return {
            value: Some(HirExpr::Integer(how, Type::I64, span)),
            span,
        }
    }

    /// `return` under `try`: keeps the value and ends the inner function.
    pub(super) fn leave_try_with(&mut self, value: Option<HirExpr>, span: Span) -> HirStmt {
        let block = self.nested.try_block.as_ref().unwrap();
        let ty = self.current_return_type.clone().unwrap_or(Type::Void);
        if let Some(value) = value {
            let target = HirExpr::Identifier(block.result.clone(), ty, span);
            self.nested.before.push(HirStmt::Assign {
                target,
                value,
                span,
            });
        }
        self.leave_try(RETURN, span)
    }

    pub(super) fn analyse_try(
        &mut self,
        body: &[Stmt],
        catch: &Option<(Option<String>, Vec<Stmt>)>,
        finally: &[Stmt],
        span: Span,
    ) -> Vec<HirStmt> {
        let outer = self.nested.try_block.take();
        let result = match &outer {
            Some(outer) => outer.result.clone(),
            None => self.fresh_name("result"),
        };
        self.nested.try_block = Some(TryBlock {
            outer_loop: self.loop_depth > 0 || outer.as_ref().is_some_and(|t| t.outer_loop),
            result: result.clone(),
            returns: false,
            breaks: false,
            continues: false,
        });
        let depth = std::mem::replace(&mut self.loop_depth, 0);
        self.enter_scope();
        let mut lines = vec![];
        if !finally.is_empty() && catch.is_some() {
            lines.extend(self.analyse_try(body, catch, &[], span));
        } else {
            for stmt in body {
                lines.extend(self.analyse_lines(stmt));
            }
        }
        self.exit_scope();
        self.loop_depth = depth;
        let block = std::mem::replace(&mut self.nested.try_block, outer).unwrap();
        let always = self.block_returns(&lines);
        lines.push(HirStmt::Return {
            value: Some(HirExpr::Integer(0, Type::I64, span)),
            span,
        });
        let ty = Type::Function(FunctionType {
            params: vec![],
            ret: Box::new(Type::I64),
        });
        let inner = self.add_inner(vec![], Type::I64, lines, true, ty, span);

        let mut out = vec![];
        let ret = self.current_return_type.clone().unwrap_or(Type::Void);
        let outermost = self.nested.try_block.is_none();
        if block.returns && outermost && ret != Type::Void {
            out.push(HirStmt::Let {
                name: result.clone(),
                ty: ret.clone(),
                value: special("@zero", vec![], ret.clone(), span),
                mutable: true,
                span,
            });
        }
        let ended = self.fresh_name("ended");
        let ended_is = |how: i64| HirExpr::Binary {
            left: Box::new(HirExpr::Identifier(ended.clone(), Type::I64, span)),
            op: HirBinaryOp::Equal,
            right: Box::new(HirExpr::Integer(how, Type::I64, span)),
            ty: Type::Bool,
            span,
        };
        out.push(HirStmt::Let {
            name: ended.clone(),
            ty: Type::I64,
            value: special("@try", vec![inner], Type::I64, span),
            mutable: true,
            span,
        });
        // What the lines under `try` wanted to do next.
        let mut next = vec![];
        let only_returns = always && !block.breaks && !block.continues;
        for (used, how) in [
            (block.breaks, BREAK),
            (block.continues, CONTINUE),
            (block.returns, RETURN),
        ] {
            if !used {
                continue;
            }
            let line = match how {
                _ if how != RETURN && self.loop_depth > 0 => match how {
                    BREAK => HirStmt::Break { span },
                    _ => HirStmt::Continue { span },
                },
                _ if !outermost => self.leave_try(how, span),
                _ => HirStmt::Return {
                    value: (ret != Type::Void)
                        .then(|| HirExpr::Identifier(result.clone(), ret.clone(), span)),
                    span,
                },
            };
            next.push(if only_returns {
                line
            } else {
                HirStmt::If {
                    condition: ended_is(how),
                    then_body: vec![line],
                    else_body: vec![],
                    span,
                }
            });
        }
        let caught = match (catch, finally.is_empty()) {
            (Some((name, body)), true) => {
                self.enter_scope();
                let mut lines = vec![];
                if let Some(name) = name {
                    lines.extend(self.caught_error(name, span));
                }
                for stmt in body {
                    lines.extend(self.analyse_lines(stmt));
                }
                self.exit_scope();
                lines
            }
            _ => {
                // The error waits while the lines under `finally` run.
                let names = [self.fresh_name("kind"), self.fresh_name("message")];
                let text = |name: &str| HirExpr::Identifier(name.into(), Type::String, span);
                for (name, part) in names.iter().zip(["@error_kind", "@error_message"]) {
                    out.push(HirStmt::Let {
                        name: name.clone(),
                        ty: Type::String,
                        value: special(part, vec![], Type::String, span),
                        mutable: true,
                        span,
                    });
                }
                self.enter_scope();
                let mut lines = vec![];
                for stmt in finally {
                    lines.extend(self.analyse_lines(stmt));
                }
                self.exit_scope();
                out.push(HirStmt::If {
                    condition: HirExpr::Bool(true, Type::Bool, span),
                    then_body: lines,
                    else_body: vec![],
                    span,
                });
                let again = names.iter().map(|n| text(n)).collect();
                vec![HirStmt::Expr(special("@throw", again, Type::Void, span))]
            }
        };
        out.push(HirStmt::If {
            condition: ended_is(-1),
            then_body: caught,
            else_body: next,
            span,
        });
        out
    }

    /// `let e: Error = {kind: ..., message: ...}`
    fn caught_error(&mut self, name: &str, span: Span) -> Option<HirStmt> {
        let error = self.resolve_known_type_name("Error");
        let Type::Struct(class) = &error else {
            return None;
        };
        let mut parts = vec![];
        for (field, part) in [("kind", "@error_kind"), ("message", "@error_message")] {
            if self.field_type(class, field) == Some(Type::String) {
                parts.push((field.into(), special(part, vec![], Type::String, span)));
            }
        }
        self.declare(Symbol {
            name: name.into(),
            kind: SymbolKind::Local,
            ty: error.clone(),
            span,
            mutable: true,
        });
        Some(HirStmt::Let {
            name: self.hir_name(name),
            ty: error.clone(),
            value: HirExpr::ObjectLiteral(parts, error, span),
            mutable: true,
            span,
        })
    }

    /// `throw "text"`, or any object with a `message`.
    pub(super) fn analyse_throw(&mut self, value: &Expr, span: Span) -> Option<Option<HirExpr>> {
        let value = self.analyse_expr(value, None)?;
        let ty = value.ty().clone();
        let parts = match &ty {
            Type::String => {
                let kind = HirExpr::String("error".into(), Type::String, span);
                vec![kind, value]
            }
            Type::Struct(class) if self.field_type(class, "message") == Some(Type::String) => {
                let has_kind = self.field_type(class, "kind") == Some(Type::String);
                let class = class.clone();
                let name = self.fresh_name("error");
                self.nested.before.push(HirStmt::Let {
                    name: name.clone(),
                    ty: ty.clone(),
                    value,
                    mutable: false,
                    span,
                });
                let part = |member: &str| HirExpr::MemberAccess {
                    object: Box::new(HirExpr::Identifier(name.clone(), ty.clone(), span)),
                    member: member.into(),
                    ty: Type::String,
                    span,
                };
                let kind = match has_kind {
                    true => part("kind"),
                    false => HirExpr::String(class, Type::String, span),
                };
                vec![kind, part("message")]
            }
            Type::Unknown | Type::Error => return None,
            _ => {
                self.errors.push(Diagnostic::error(
                    "E2024",
                    format!("`throw` needs text or an object with a `message`, found `{ty}`"),
                    span,
                ));
                return Some(None);
            }
        };
        Some(Some(special("@throw", parts, Type::Void, span)))
    }

    // ---- Inner functions become functions of the program. ----

    pub(super) fn lift_nested(&mut self, mut function: HirFunction) -> HirFunction {
        let inner = std::mem::take(&mut self.nested.inner);
        if inner.is_empty() {
            return function;
        }
        let mut lift = Lift {
            locals: &self.nested.used,
            uses: vec![],
            types: HashMap::new(),
            boxes: HashSet::new(),
            inner,
        };
        for id in 0..lift.inner.len() {
            let uses = lift.free_variables(id);
            lift.boxes.extend(uses.iter().cloned());
            lift.uses.push(uses);
        }
        lift.rewrite(&mut function, None);
        for id in 0..lift.inner.len() {
            let mut inner = lift.inner[id].function.clone();
            lift.rewrite(&mut inner, Some(id));
            self.nested.finished.push(inner);
        }
        function
    }
}

fn environment(span: Span) -> HirParameter {
    HirParameter {
        name: "agi_env".into(),
        ty: pointer_to(&any_pointer()),
        span,
    }
}

struct Lift<'a> {
    locals: &'a HashSet<String>,
    /// Variables of outer functions that each inner function uses.
    uses: Vec<Vec<String>>,
    types: HashMap<String, Type>,
    boxes: HashSet<String>,
    inner: Vec<Inner>,
}

impl Lift<'_> {
    fn free_variables(&mut self, id: usize) -> Vec<String> {
        let mut found: Vec<(String, Type)> = vec![];
        let mut declared: HashSet<String> = HashSet::new();
        let mut deeper = vec![];
        let function = &mut self.inner[id].function;
        declared.extend(function.params.iter().map(|p| p.name.clone()));
        visit_hir_block(
            &mut function.body,
            &mut |expr| {
                if let Some(id) = inner_number(expr) {
                    deeper.push(id);
                }
                if let HirExpr::Identifier(name, ty, _) = expr {
                    found.push((name.clone(), ty.clone()));
                }
            },
            &mut |line| match line {
                HirStmt::Let { name, .. } => {
                    declared.insert(name.clone());
                }
                HirStmt::ForIn {
                    key_name,
                    value_name,
                    ..
                } => {
                    declared.insert(key_name.clone());
                    declared.extend(value_name.clone());
                }
                _ => {}
            },
        );
        for id in deeper {
            for name in self.free_variables(id) {
                let ty = self.types[&name].clone();
                found.push((name, ty));
            }
        }
        let mut names: Vec<String> = vec![];
        for (name, ty) in found {
            if self.locals.contains(&name) && !declared.contains(&name) && !names.contains(&name) {
                self.types.insert(name.clone(), ty);
                names.push(name);
            }
        }
        names
    }

    fn rewrite(&self, function: &mut HirFunction, id: Option<usize>) {
        let span = function.span;
        // `self` arrives as an address in methods, and in a box otherwise.
        let own_self = id.is_none();
        let mut start = vec![];
        for param in &function.params {
            if self.boxes.contains(&param.name) && param.name != "self" {
                let value = HirExpr::Identifier(param.name.clone(), param.ty.clone(), span);
                start.push(make_box(&param.name, value, &param.ty, span));
            }
        }
        visit_hir_block(
            &mut function.body,
            &mut |expr| self.rewrite_expr(expr, own_self),
            &mut |line| match line {
                HirStmt::Let {
                    name,
                    ty,
                    value,
                    span,
                    ..
                } if self.boxes.contains(name) => {
                    let known = match ty {
                        Type::Unknown => self.types[name].clone(),
                        ty => ty.clone(),
                    };
                    *line = make_box(name, value.clone(), &known, *span);
                }
                HirStmt::ForIn {
                    key_name,
                    value_name,
                    body,
                    span,
                    ..
                } => {
                    for name in [Some(&*key_name), value_name.as_ref()]
                        .into_iter()
                        .flatten()
                    {
                        if let Some(ty) = self.types.get(name).filter(|_| self.boxes.contains(name))
                        {
                            let value = HirExpr::Identifier(name.clone(), ty.clone(), *span);
                            body.insert(0, make_box(name, value, ty, *span));
                        }
                    }
                }
                _ => {}
            },
        );
        if let Some(id) = id {
            let parameter = environment(span);
            for (i, name) in self.uses[id].iter().enumerate() {
                let env = HirExpr::Identifier(parameter.name.clone(), parameter.ty.clone(), span);
                let ty = pointer_to(&self.types[name]);
                start.push(HirStmt::Let {
                    name: box_name(name),
                    ty: ty.clone(),
                    value: at(env, i as i64 + 1, &ty, span),
                    mutable: true,
                    span,
                });
            }
            function.params.push(parameter);
        }
        function.body.splice(0..0, start);
    }

    fn rewrite_expr(&self, expr: &mut HirExpr, own_self: bool) {
        let span = expr.span();
        if let HirExpr::Identifier(name, ty, _) = expr {
            if self.boxes.contains(name) && !(name == "self" && own_self) {
                *expr = at(boxed(name, ty, span), 0, ty, span);
            }
            return;
        }
        let Some(id) = inner_number(expr) else {
            return;
        };
        let inner = &self.inner[id];
        let ty = expr.ty().clone();
        let mut parts = vec![HirExpr::Identifier(
            inner.function.name.clone(),
            ty.clone(),
            span,
        )];
        for name in &self.uses[id] {
            let known = &self.types[name];
            let object = || HirExpr::Identifier("self".into(), known.clone(), span);
            parts.push(match (name == "self", own_self, inner.is_try) {
                (true, true, true) => special("@address", vec![object()], pointer_to(known), span),
                (true, true, false) => special("@box", vec![object()], pointer_to(known), span),
                (true, false, false) => {
                    let copy = at(boxed(name, known, span), 0, known, span);
                    special("@box", vec![copy], pointer_to(known), span)
                }
                _ => boxed(name, known, span),
            });
        }
        *expr = special("@closure", parts, ty, span);
    }
}
