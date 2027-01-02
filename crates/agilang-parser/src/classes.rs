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

use agilang_ast::visit::{fill, fill_function, visit_block, Bound};
use agilang_ast::*;
use agilang_diagnostics::Diagnostic;
use agilang_source::Span;
use std::collections::HashSet;

#[derive(Clone)]
pub(crate) struct ClassField {
    pub field: StructField,
    pub default: Option<Expr>,
}

#[derive(Clone)]
pub(crate) struct Class {
    pub name: String,
    pub type_params: Vec<String>,
    pub base: Option<(String, Span)>,
    pub implements: Vec<TypeRef>,
    pub fields: Vec<ClassField>,
    pub methods: Vec<Function>,
    /// Lines that are neither, as framework classes have.
    pub other_lines: Vec<Span>,
    pub span: Span,
}

fn find<'a>(classes: &'a [Class], name: &str) -> Option<&'a Class> {
    classes.iter().find(|c| c.name == name)
}

/// Splits `i64,Map<string,T>` at its outer commas.
fn type_arguments(list: &str) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut depth = 0;
    let mut last = ' ';
    for c in list.chars() {
        match c {
            '<' | '(' => depth += 1,
            '>' if last == '-' => {}
            '>' | ')' => depth -= 1,
            _ => {}
        }
        last = c;
        if c == ',' && depth == 0 {
            parts.push(String::new());
        } else {
            parts.last_mut().unwrap().push(c);
        }
    }
    parts
}

/// The class and those it extends, nearest first. `T` of a class above is
/// what the class below wrote for it.
fn chain(classes: &[Class], class: &Class) -> Result<Vec<Class>, Diagnostic> {
    let mut chain = vec![class.clone()];
    while let Some((base, span)) = chain[chain.len() - 1].base.clone() {
        let (base, given) = match base.split_once('<') {
            Some((base, rest)) => (base, type_arguments(&rest[..rest.len() - 1])),
            None => (base.as_str(), vec![]),
        };
        let Some(next) = find(classes, base) else {
            if chain.iter().all(|c| c.fields.is_empty()) {
                return Ok(chain); // a framework class
            }
            return Err(Diagnostic::error(
                "E180",
                format!("unknown class `{base}`; a class and its base must be in the same file"),
                span,
            ));
        };
        if chain.iter().any(|c| c.name == next.name) {
            return Err(Diagnostic::error(
                "E181",
                format!("class `{}` extends itself", next.name),
                span,
            ));
        }
        if next.type_params.len() != given.len() {
            return Err(Diagnostic::error(
                "E196",
                format!("write the types of `{base}`: `extends {}`", own_name(next)),
                span,
            ));
        }
        let bound: Bound = next.type_params.iter().cloned().zip(given).collect();
        let mut next = next.clone();
        for field in &mut next.fields {
            field.field.ty.name = fill(&field.field.ty.name, &bound);
        }
        if let Some((name, _)) = &mut next.base {
            *name = fill(name, &bound);
        }
        for method in &mut next.methods {
            *method = fill_function(method, method.name.clone(), &bound);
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
            kind: StructKind::Plain,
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
        // The compiler checks this, so a missing method is found here.
        for wanted in class
            .implements
            .iter()
            .filter(|_| class.type_params.is_empty())
        {
            let mut wanted = wanted.clone();
            wanted.span = class.span;
            functions.push(Function {
                name: format!("agi_check_{}_{}", class.name, functions.len()),
                type_params: vec![],
                params: vec![Parameter::new(
                    "object",
                    Some(TypeRef {
                        name: class.name.clone(),
                        span: class.span,
                    }),
                    class.span,
                )],
                return_type: Some(wanted),
                body: vec![Stmt::Return {
                    value: Some(Expr::Identifier("object".into(), class.span)),
                    span: class.span,
                }],
                span: class.span,
            });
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
    chain: &'a [Class],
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
        if let Some(receiver) = method.params.first_mut().filter(|p| p.name == "self") {
            receiver.ty = Some(TypeRef {
                name: own_name(&self.chain[0]),
                span: receiver.span,
            });
        }
        // `super.m(...)` calls the version above the one written here.
        let mut calls = vec![];
        for stmt in &mut method.body {
            visit_block(
                std::slice::from_mut(stmt),
                &mut |expr| {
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
                },
                &mut |_| {},
            );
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
                visit_block(
                    std::slice::from_mut(stmt),
                    &mut |expr| {
                        if let Expr::Identifier(name, _) = expr {
                            if *name == mark {
                                name.clone_from(&target);
                            }
                        }
                    },
                    &mut |_| {},
                );
            }
        }
        self.functions.push(method);
        Some(function)
    }
}

/// The value of a field that neither has a default nor is a parameter.
fn empty_value(ty: &str, span: Span) -> Option<Expr> {
    Some(match ty {
        "i8" | "i16" | "i32" | "i64" | "int" | "u8" | "u16" | "u32" | "u64" | "uintptr" => {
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
        _ if ty.starts_with("Option<") => Expr::Identifier("null".into(), span),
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
/// that have no default, in order, and then the others if they are given.
fn constructor(
    class: &Class,
    chain: &[Class],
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
    let mut optional = vec![];
    let mut values = vec![];
    for ClassField { field, default } in fields {
        let value = match default {
            Some(value) if init.is_none() => {
                let ty = Some(field.ty.clone());
                let mut param = Parameter::new(field.name.clone(), ty, field.span);
                param.default = Some(value.clone());
                optional.push(param);
                Expr::Identifier(field.name.clone(), field.span)
            }
            Some(value) => value.clone(),
            None if init.is_none() => {
                let ty = Some(field.ty.clone());
                params.push(Parameter::new(field.name.clone(), ty, field.span));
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
    params.append(&mut optional);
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
                .map(|p| {
                    let value = Expr::Identifier(p.name.clone(), p.span);
                    match p.rest {
                        true => Expr::Named("...".into(), Box::new(value), p.span),
                        false => value,
                    }
                })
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
