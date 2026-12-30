//! Turns classes into the structs and functions that the rest of the compiler
//! understands.
//!
//! A class with fields `C` becomes a struct `C`, a function `C__m` for each of
//! its methods, whose first parameter `self` refers to the object itself, and a
//! function `C__new` that creates an object. Inherited fields come first, and
//! inherited methods are compiled again for each class, so a method that calls
//! `self.other()` finds the version of the object's own class.
//!
//! Classes without fields, their own or inherited, are the controllers and
//! similar classes of the web framework. Their methods stay plain functions.

use agilang_ast::*;
use agilang_diagnostics::Diagnostic;
use agilang_source::Span;
use std::collections::HashSet;

pub(crate) struct ClassField {
    pub field: StructField,
    pub default: Option<Expr>,
}

pub(crate) struct Class {
    pub name: String,
    pub type_params: Vec<String>,
    pub base: Option<(String, Span)>,
    pub fields: Vec<ClassField>,
    pub methods: Vec<Function>,
    /// Lines that are neither, as framework classes have.
    pub other_lines: Vec<Span>,
    pub span: Span,
}

fn find<'a>(classes: &'a [Class], name: &str) -> Option<&'a Class> {
    classes.iter().find(|c| c.name == name)
}

/// The class and those it extends, nearest first.
fn chain<'a>(classes: &'a [Class], class: &'a Class) -> Result<Vec<&'a Class>, Diagnostic> {
    let mut chain = vec![class];
    while let Some((base, span)) = &chain[chain.len() - 1].base {
        let Some(next) = find(classes, base) else {
            if chain.iter().all(|c| c.fields.is_empty()) {
                return Ok(chain); // a framework class
            }
            return Err(Diagnostic::error(
                "E180",
                format!("unknown class `{base}`; a class and its base must be in the same file"),
                *span,
            ));
        };
        if chain.iter().any(|c| c.name == next.name) {
            return Err(Diagnostic::error(
                "E181",
                format!("class `{}` extends itself", next.name),
                *span,
            ));
        }
        chain.push(next);
    }
    Ok(chain)
}

pub(crate) fn lower(
    classes: Vec<Class>,
    structs: &mut Vec<StructDecl>,
    functions: &mut Vec<Function>,
    errors: &mut Vec<Diagnostic>,
) {
    for class in &classes {
        let chain = match chain(&classes, class) {
            Ok(chain) => chain,
            Err(error) => {
                errors.push(error);
                continue;
            }
        };
        if chain.iter().all(|c| c.fields.is_empty()) {
            functions.extend(class.methods.iter().cloned());
            continue;
        }
        for line in &class.other_lines {
            errors.push(Diagnostic::error(
                "E185",
                "expected a field, `name: type`, or a method",
                *line,
            ));
        }
        let mut fields: Vec<&ClassField> = vec![];
        for field in chain.iter().rev().flat_map(|c| &c.fields) {
            if fields.iter().any(|f| f.field.name == field.field.name) {
                errors.push(Diagnostic::error(
                    "E182",
                    format!("field `{}` already exists", field.field.name),
                    field.field.span,
                ));
            }
            fields.push(field);
        }
        structs.push(StructDecl {
            name: class.name.clone(),
            type_params: class.type_params.clone(),
            fields: fields.iter().map(|f| f.field.clone()).collect(),
            span: class.span,
        });
        let mut methods = Methods {
            class: &class.name,
            chain: &chain,
            done: HashSet::new(),
            functions,
            errors,
        };
        let names: Vec<String> = chain
            .iter()
            .flat_map(|c| c.methods.iter().map(|m| m.name.clone()))
            .collect();
        for name in names {
            methods.add(0, &name);
        }
        match constructor(class, &chain, &fields) {
            Ok(function) => functions.push(function),
            Err(error) => errors.push(error),
        }
    }
    for class in &classes {
        for field in &class.fields {
            if contains(structs, &field.field.ty.name, &class.name, &mut vec![]) {
                errors.push(Diagnostic::error(
                    "E186",
                    format!("an object of class `{}` cannot contain itself", class.name),
                    field.field.span,
                ));
            }
        }
    }
}

fn contains<'a>(
    structs: &'a [StructDecl],
    outer: &'a str,
    inner: &str,
    seen: &mut Vec<&'a str>,
) -> bool {
    if outer == inner {
        return true;
    }
    if seen.contains(&outer) {
        return false;
    }
    seen.push(outer);
    structs
        .iter()
        .filter(|s| s.name == outer)
        .flat_map(|s| &s.fields)
        .any(|f| contains(structs, &f.ty.name, inner, seen))
}

struct Methods<'a> {
    class: &'a str,
    chain: &'a [&'a Class],
    done: HashSet<String>,
    functions: &'a mut Vec<Function>,
    errors: &'a mut Vec<Diagnostic>,
}

/// `List<T>` inside the class `List`.
fn own_name(class: &Class) -> String {
    if class.type_params.is_empty() {
        class.name.clone()
    } else {
        format!("{}<{}>", class.name, class.type_params.join(","))
    }
}

impl Methods<'_> {
    /// Adds the method that `level` classes up the chain, or the nearest one
    /// above, defines. Returns its function name.
    fn add(&mut self, level: usize, name: &str) -> Option<String> {
        let (at, method) = self
            .chain
            .iter()
            .enumerate()
            .skip(level)
            .find_map(|(i, c)| {
                c.methods
                    .iter()
                    .find(|m| m.name == name)
                    .map(|method| (i, method))
            })?;
        let function = if level == 0 {
            format!("{}__{name}", self.class)
        } else {
            format!("{}__{}__{name}", self.class, self.chain[at].name)
        };
        if !self.done.insert(function.clone()) {
            return Some(function);
        }
        let mut method = method.clone();
        method.name = function.clone();
        let mut type_params = self.chain[0].type_params.clone();
        type_params.append(&mut method.type_params);
        method.type_params = type_params;
        if let Some(receiver) = method.params.first_mut() {
            receiver.ty = Some(TypeRef {
                name: own_name(self.chain[0]),
                span: receiver.span,
            });
        }
        // `super.m(...)` calls the version above the one written here.
        let mut calls = vec![];
        for stmt in &mut method.body {
            visit_stmt(stmt, &mut |expr| {
                if let Expr::Call { callee, args, .. } = expr {
                    if let Expr::MemberAccess {
                        object,
                        member,
                        span,
                    } = callee.as_ref()
                    {
                        if matches!(object.as_ref(), Expr::Identifier(n, _) if n == "super") {
                            calls.push((member.clone(), *span));
                            args.insert(0, Expr::Identifier("self".into(), *span));
                            let target = format!("\0{member}");
                            **callee = Expr::Identifier(target, *span);
                        }
                    }
                }
            });
        }
        for (member, span) in calls {
            let Some(target) = self.add(at + 1, &member) else {
                self.errors.push(Diagnostic::error(
                    "E183",
                    format!("no class above has a method `{member}`"),
                    span,
                ));
                continue;
            };
            let mark = format!("\0{member}");
            for stmt in &mut method.body {
                visit_stmt(stmt, &mut |expr| {
                    if let Expr::Identifier(name, _) = expr {
                        if *name == mark {
                            name.clone_from(&target);
                        }
                    }
                });
            }
        }
        self.functions.push(method);
        Some(function)
    }
}

/// The value of a field that neither has a default nor is a parameter.
fn empty_value(ty: &str, span: Span) -> Option<Expr> {
    Some(match ty {
        "i8" | "i16" | "i32" | "i64" | "int" | "u8" | "u16" | "u32" | "u64" => {
            Expr::Integer(0, span)
        }
        "f32" | "f64" => Expr::Float(0.0, span),
        "bool" => Expr::Bool(false, span),
        "string" => Expr::String(String::new(), span),
        _ if ["List<", "Map<", "Set<"].iter().any(|t| ty.starts_with(t)) => Expr::Call {
            callee: Box::new(Expr::Identifier(ty.into(), span)),
            args: vec![],
            span,
        },
        _ if ty.starts_with("ptr") || ty.starts_with("fn(") => {
            Expr::Identifier("null".into(), span)
        }
        _ if ty.starts_with("array") || ty.starts_with("list") || ty.ends_with("[]") => {
            Expr::ListLiteral(vec![], span)
        }
        _ => return None,
    })
}

/// `C(...)`. With an `init` method it takes the parameters of `init`, and the
/// fields start with their defaults or empty. Without one it takes the fields
/// that have no default, in order.
fn constructor(
    class: &Class,
    chain: &[&Class],
    fields: &[&ClassField],
) -> Result<Function, Diagnostic> {
    let span = class.span;
    let init = chain
        .iter()
        .find_map(|c| c.methods.iter().find(|m| m.name == "init"));
    let own_type = TypeRef {
        name: own_name(class),
        span,
    };
    let object = || Expr::Identifier("new_object".into(), span);
    let mut params = vec![];
    let mut values = vec![];
    for ClassField { field, default } in fields {
        let value = match default {
            Some(value) => value.clone(),
            None if init.is_none() => {
                params.push(Parameter {
                    name: field.name.clone(),
                    ty: Some(field.ty.clone()),
                    span: field.span,
                });
                Expr::Identifier(field.name.clone(), field.span)
            }
            None => empty_value(&field.ty.name, field.span).ok_or_else(|| {
                Diagnostic::error(
                    "E184",
                    format!(
                        "field `{}` needs a default value, because `init` starts without one",
                        field.name
                    ),
                    field.span,
                )
            })?,
        };
        values.push((field.name.clone(), value));
    }
    let mut body = vec![Stmt::Let {
        name: "new_object".into(),
        ty: Some(own_type.clone()),
        value: Expr::ObjectLiteral(values, span),
        mutable: true,
        span,
    }];
    if let Some(init) = init {
        params = init.params[1..].to_vec();
        body.push(Stmt::Expr(Expr::Call {
            callee: Box::new(Expr::MemberAccess {
                object: Box::new(object()),
                member: "init".into(),
                span,
            }),
            args: params
                .iter()
                .map(|p| Expr::Identifier(p.name.clone(), p.span))
                .collect(),
            span,
        }));
    }
    body.push(Stmt::Return {
        value: Some(object()),
        span,
    });
    Ok(Function {
        name: format!("{}__new", class.name),
        type_params: class.type_params.clone(),
        params,
        return_type: Some(own_type),
        body,
        span,
    })
}

fn visit_stmt(stmt: &mut Stmt, visit: &mut dyn FnMut(&mut Expr)) {
    let all = |body: &mut Vec<Stmt>, visit: &mut dyn FnMut(&mut Expr)| {
        body.iter_mut().for_each(|s| visit_stmt(s, visit));
    };
    match stmt {
        Stmt::Let { value, .. } | Stmt::Expr(value) => visit_expr(value, visit),
        Stmt::Assign { target, value, .. } => {
            visit_expr(target, visit);
            visit_expr(value, visit);
        }
        Stmt::Return { value, .. } => {
            if let Some(value) = value {
                visit_expr(value, visit);
            }
        }
        Stmt::If {
            condition,
            then_body,
            else_body,
            ..
        } => {
            visit_expr(condition, visit);
            all(then_body, visit);
            all(else_body, visit);
        }
        Stmt::Match { subject, arms, .. } => {
            visit_expr(subject, visit);
            arms.iter_mut().for_each(|arm| all(&mut arm.body, visit));
        }
        Stmt::While {
            condition, body, ..
        } => {
            visit_expr(condition, visit);
            all(body, visit);
        }
        Stmt::ForIn { iterable, body, .. } => {
            visit_expr(iterable, visit);
            all(body, visit);
        }
        Stmt::Try {
            body,
            catch,
            finally,
            ..
        } => {
            all(body, visit);
            if let Some((_, body)) = catch {
                all(body, visit);
            }
            all(finally, visit);
        }
        Stmt::Break { .. } | Stmt::Continue { .. } => {}
    }
}

fn visit_expr(expr: &mut Expr, visit: &mut dyn FnMut(&mut Expr)) {
    visit(expr);
    match expr {
        Expr::ListLiteral(items, _) => items.iter_mut().for_each(|e| visit_expr(e, visit)),
        Expr::ObjectLiteral(items, _) => items.iter_mut().for_each(|(_, e)| visit_expr(e, visit)),
        Expr::MemberAccess { object, .. } => visit_expr(object, visit),
        Expr::Index { object, index, .. } => {
            visit_expr(object, visit);
            visit_expr(index, visit);
        }
        Expr::Call { callee, args, .. } => {
            visit_expr(callee, visit);
            args.iter_mut().for_each(|e| visit_expr(e, visit));
        }
        Expr::Binary { left, right, .. } => {
            visit_expr(left, visit);
            visit_expr(right, visit);
        }
        Expr::Unary { operand, .. } => visit_expr(operand, visit),
        Expr::Lambda(function) => {
            function.body.iter_mut().for_each(|s| visit_stmt(s, visit));
        }
        Expr::Identifier(..)
        | Expr::Integer(..)
        | Expr::Float(..)
        | Expr::String(..)
        | Expr::Bool(..) => {}
    }
}
