//! Shorter ways to write things that the rest of the compiler already knows.
use super::*;
use agilang_ast::visit::{fill, Bound};

pub(super) fn name(text: impl Into<String>, span: Span) -> Expr {
    Expr::Identifier(text.into(), span)
}

pub(super) fn call(function: impl Into<String>, args: Vec<Expr>, span: Span) -> Expr {
    Expr::Call {
        callee: Box::new(name(function, span)),
        args,
        span,
    }
}

pub(super) fn member(object: Expr, member: impl Into<String>) -> Expr {
    let span = object.span();
    Expr::MemberAccess {
        object: Box::new(object),
        member: member.into(),
        span,
    }
}

pub(super) fn method(object: Expr, called: &str, args: Vec<Expr>) -> Expr {
    let span = object.span();
    Expr::Call {
        callee: Box::new(member(object, called)),
        args,
        span,
    }
}

fn binary(left: Expr, op: BinaryOp, right: Expr) -> Expr {
    let span = left.span().join(right.span());
    Expr::Binary {
        left: Box::new(left),
        op,
        right: Box::new(right),
        span,
    }
}

pub(super) fn ty(name: impl Into<String>, span: Span) -> TypeRef {
    TypeRef {
        name: name.into(),
        span,
    }
}

fn variable(to: &str, of: Option<TypeRef>, value: Expr, mutable: bool, span: Span) -> Stmt {
    Stmt::Let {
        name: to.into(),
        ty: of,
        value,
        mutable,
        span,
    }
}

fn give_back(value: Expr) -> Stmt {
    let span = value.span();
    Stmt::Return {
        value: Some(value),
        span,
    }
}

fn index(object: Expr, at: i64) -> Expr {
    let span = object.span();
    Expr::Index {
        object: Box::new(object),
        index: Box::new(Expr::Integer(at, span)),
        span,
    }
}

fn function(name: String, params: Vec<Parameter>, result: TypeRef, body: Vec<Stmt>) -> Function {
    let span = result.span;
    Function {
        name,
        type_params: vec![],
        params,
        return_type: Some(result),
        body,
        span,
    }
}

/// Default values other than constants are made by a function, so that names
/// in them mean what they mean where the function stands.
fn is_constant(value: &Expr) -> bool {
    match value {
        Expr::Integer(..) | Expr::Float(..) | Expr::String(..) | Expr::Bool(..) => true,
        Expr::Identifier(name, _) => name == "null",
        Expr::ListLiteral(items, _) => items.iter().all(is_constant),
        Expr::ObjectLiteral(items, _) => items.iter().all(|(_, v)| is_constant(v)),
        _ => false,
    }
}

pub(super) fn lift_defaults(functions: &mut Vec<Function>, errors: &mut Vec<Diagnostic>) {
    let mut made = vec![];
    for f in functions.iter_mut() {
        for param in &mut f.params {
            let Some(value) = &mut param.default else {
                continue;
            };
            if is_constant(value) {
                continue;
            }
            let Some(result) = &param.ty else {
                errors.push(Diagnostic::error(
                    "E191",
                    format!("`{}` needs a type", param.name),
                    param.span,
                ));
                continue;
            };
            let maker = format!("agi_default_{}_{}", f.name.replace("__", "_"), param.name);
            let span = value.span();
            let used = std::mem::replace(value, call(maker.clone(), vec![], span));
            let mut maker = function(
                maker,
                vec![],
                ty(result.name.clone(), span),
                vec![give_back(used)],
            );
            maker.type_params = f
                .type_params
                .iter()
                .filter(|p| {
                    let bound: Bound = [((*p).clone(), "?".to_string())].into();
                    fill(&result.name, &bound) != result.name
                })
                .cloned()
                .collect();
            made.push(maker);
        }
    }
    functions.append(&mut made);
}

/// Turns a function that contains `yield` into one that returns the generator
/// at once.
pub(super) fn generator(mut f: Function, errors: &mut Vec<Diagnostic>) -> Function {
    let span = f.span;
    let result = f.return_type.clone();
    let Some(result) = result.filter(|t| t.name.starts_with("Generator<")) else {
        errors.push(Diagnostic::error(
            "E192",
            "a function with `yield` returns a `Generator<T>`",
            span,
        ));
        return f;
    };
    let work = function(
        String::new(),
        vec![],
        ty("void", span),
        std::mem::take(&mut f.body),
    );
    f.body = vec![
        variable("agi_gen", None, call(result.name, vec![], span), true, span),
        Stmt::Expr(method(
            name("agi_gen", span),
            "begin",
            vec![Expr::Lambda(Box::new(work))],
        )),
        give_back(name("agi_gen", span)),
    ];
    f
}

pub(super) struct DataEnum {
    pub name: String,
    pub type_params: Vec<String>,
    pub variants: Vec<(String, Vec<TypeRef>, Span)>,
    pub methods: Vec<Function>,
    pub span: Span,
}

fn full_name(name: &str, params: &[String]) -> String {
    match params.is_empty() {
        true => name.into(),
        false => format!("{name}<{}>", params.join(",")),
    }
}

/// An enum whose variants hold values: a struct with a function for each
/// variant.
pub(super) fn lower_enum(
    e: DataEnum,
    structs: &mut Vec<StructDecl>,
    functions: &mut Vec<Function>,
) {
    let span = e.span;
    let own = ty(full_name(&e.name, &e.type_params), span);
    let mut fields = vec![StructField {
        name: "agi_tag".into(),
        ty: ty("i64", span),
        count: 0,
        span,
    }];
    let mut shapes = vec![];
    let mut made = vec![];
    let mut equals = vec![];
    let mut text = vec![];
    let object = |n: &str| name(n, span);
    for (tag, (variant, types, at)) in e.variants.iter().enumerate() {
        let mut boxed = vec![];
        let mut params = vec![];
        let mut body = vec![
            variable(
                "agi_made",
                Some(own.clone()),
                call("zero_of", vec![name(own.name.clone(), span)], span),
                true,
                span,
            ),
            Stmt::Assign {
                target: member(object("agi_made"), "agi_tag"),
                value: Expr::Integer(tag as i64, span),
                span,
            },
        ];
        let mut same = Expr::Bool(true, span);
        let mut shown = Expr::String(variant.clone(), span);
        for (i, of) in types.iter().enumerate() {
            // A value that can hold the enum itself lives behind a pointer.
            let far = e.type_params.contains(&of.name)
                || of.name.trim_end_matches('?') == e.name
                || of.name == own.name
                || of.name.starts_with("Option<");
            boxed.push(far);
            let field = format!("{variant}_{i}");
            let param = format!("value_{i}");
            fields.push(StructField {
                name: field.clone(),
                ty: match far {
                    true => ty(format!("ptr<{}>", of.name), of.span),
                    false => of.clone(),
                },
                count: 0,
                span: *at,
            });
            let mut given = name(param.clone(), span);
            if far {
                let place = format!("place_{i}");
                let size = call("size_of", vec![name(of.name.clone(), span)], span);
                body.push(variable(
                    &place,
                    Some(ty(format!("ptr<{}>", of.name), span)),
                    call("own_alloc", vec![size], span),
                    true,
                    span,
                ));
                body.push(Stmt::Assign {
                    target: index(name(place.clone(), span), 0),
                    value: given,
                    span,
                });
                given = name(place, span);
            }
            body.push(Stmt::Assign {
                target: member(object("agi_made"), field.clone()),
                value: given,
                span,
            });
            params.push(Parameter::new(param, Some(of.clone()), *at));
            let value = |of: &str| {
                let value = member(object(of), field.clone());
                if far {
                    index(value, 0)
                } else {
                    value
                }
            };
            same = binary(
                same,
                BinaryOp::And,
                binary(value("self"), BinaryOp::Equal, value("other")),
            );
            let start = Expr::String(if i == 0 { "(" } else { ", " }.into(), span);
            shown = binary(
                binary(shown, BinaryOp::Add, start),
                BinaryOp::Add,
                call("to_text", vec![value("self")], span),
            );
            if i + 1 == types.len() {
                shown = binary(shown, BinaryOp::Add, Expr::String(")".into(), span));
            }
        }
        shapes.push(DataVariant {
            name: variant.clone(),
            boxed,
        });
        body.push(give_back(object("agi_made")));
        made.push(function(
            format!("{}__{variant}", e.name),
            params,
            own.clone(),
            body,
        ));
        let is_it = binary(
            member(object("self"), "agi_tag"),
            BinaryOp::Equal,
            Expr::Integer(tag as i64, span),
        );
        for (lines, value) in [(&mut equals, same), (&mut text, shown)] {
            lines.push(Stmt::If {
                condition: is_it.clone(),
                then_body: vec![give_back(value)],
                else_body: vec![],
                span,
            });
        }
    }
    equals.insert(
        0,
        Stmt::If {
            condition: binary(
                member(object("self"), "agi_tag"),
                BinaryOp::NotEqual,
                member(object("other"), "agi_tag"),
            ),
            then_body: vec![give_back(Expr::Bool(false, span))],
            else_body: vec![],
            span,
        },
    );
    equals.push(give_back(Expr::Bool(true, span)));
    text.push(give_back(Expr::String(String::new(), span)));
    let own_self = || Parameter::new("self", Some(own.clone()), span);
    let other = Parameter::new("other", Some(own.clone()), span);
    for (method, params, result, body) in [
        ("equals", vec![own_self(), other], "bool", equals),
        ("to_text", vec![own_self()], "string", text),
    ] {
        if !e.methods.iter().any(|m| m.name == method) {
            let name = format!("{}__{method}", e.name);
            made.push(function(name, params, ty(result, span), body));
        }
    }
    for mut method in e.methods {
        method.name = format!("{}__{}", e.name, method.name);
        if let Some(first) = method.params.first_mut().filter(|p| p.name == "self") {
            first.ty = Some(own.clone());
        }
        made.push(method);
    }
    for mut f in made {
        let own_params = std::mem::take(&mut f.type_params);
        f.type_params = e.type_params.iter().cloned().chain(own_params).collect();
        functions.push(f);
    }
    structs.push(StructDecl {
        name: e.name,
        type_params: e.type_params,
        fields,
        kind: StructKind::Variants(shapes),
        span,
    });
}

impl Parser<'_> {
    /// `if a > b` after a value, `x for x in xs` and so on never start with
    /// these words by accident, because each needs more after it.
    pub(super) fn conditional(&mut self) -> Option<Expr> {
        let value = self.logical_or()?;
        if !self.at(&TokenKind::If) {
            return Some(value);
        }
        let start = self.cursor;
        self.advance();
        let condition = self.logical_or()?;
        if self.eat(&TokenKind::Else).is_none() {
            // The `if` of a list or of a `match` line.
            self.cursor = start;
            return Some(value);
        }
        let other = self.expression()?;
        let span = value.span().join(other.span());
        Some(call("@if", vec![condition, value, other], span))
    }

    /// `x * 2 for x in xs if x > 0`, after the first part.
    pub(super) fn comprehension(&mut self, value: Expr) -> Option<Expr> {
        let start = value.span();
        self.expect(&TokenKind::For, "E140", "expected `for`")?;
        let mut names = vec![self.identifier("expected loop variable")?.0];
        if self.eat(&TokenKind::Comma).is_some() {
            names.push(self.identifier("expected loop value variable")?.0);
        }
        self.expect(&TokenKind::In, "E141", "expected `in`")?;
        let iterable = self.logical_or()?;
        let mut line = Stmt::Expr(value);
        self.skip_container_layout();
        if self.eat(&TokenKind::If).is_some() {
            line = Stmt::If {
                condition: self.logical_or()?,
                then_body: vec![line],
                else_body: vec![],
                span: start,
            };
        }
        let mut names = names.into_iter();
        let body = vec![Stmt::ForIn {
            key_name: names.next().unwrap(),
            value_name: names.next(),
            iterable,
            body: vec![line],
            span: start,
        }];
        let work = function(String::new(), vec![], ty("?", start), body);
        Some(call("@list", vec![Expr::Lambda(Box::new(work))], start))
    }

    /// `[...]` after a value: an element or a part.
    pub(super) fn element(&mut self, object: Expr) -> Option<Expr> {
        let first = match self.at(&TokenKind::Colon) {
            true => None,
            false => Some(self.expression()?),
        };
        let part = self.eat(&TokenKind::Colon).is_some();
        let last = match part && !self.at(&TokenKind::RBracket) {
            true => Some(self.expression()?),
            false => None,
        };
        let end = self
            .expect(&TokenKind::RBracket, "E123", "expected `]`")?
            .span
            .end;
        let span = self.span(object.span().start, end);
        if part {
            let first = first.unwrap_or(Expr::Integer(0, span));
            let last = last.unwrap_or(Expr::Integer(i64::MAX, span));
            return Some(call("@slice", vec![object, first, last], span));
        }
        Some(Expr::Index {
            object: Box::new(object),
            index: Box::new(first?),
            span,
        })
    }

    /// The arguments of a call, after `(`.
    pub(super) fn arguments(&mut self) -> Option<(Vec<Expr>, usize)> {
        let mut args = vec![];
        while !self.at(&TokenKind::RParen) {
            if self.at_dots() {
                let start = self.dots();
                let value = self.expression()?;
                let span = start.join(value.span());
                args.push(Expr::Named("...".into(), Box::new(value), span));
            } else if matches!(self.current().kind, TokenKind::Identifier(_))
                && self.peek(1) == Some(&TokenKind::Equal)
            {
                let (name, start) = self.identifier("expected a name")?;
                self.advance();
                let value = self.expression()?;
                let span = start.join(value.span());
                args.push(Expr::Named(name, Box::new(value), span));
            } else {
                args.push(self.expression()?);
            }
            if self.eat(&TokenKind::Comma).is_none() {
                break;
            }
        }
        let end = self.expect(&TokenKind::RParen, "E122", "expected `)`")?;
        Some((args, end.span.end))
    }

    pub(super) fn at_dots(&self) -> bool {
        (0..3).all(|i| self.peek(i) == Some(&TokenKind::Dot))
    }
    pub(super) fn dots(&mut self) -> Span {
        let start = self.advance().span;
        self.advance();
        start.join(self.advance().span)
    }

    /// The parameters of a function, up to `)`.
    pub(super) fn parameters(&mut self, params: &mut Vec<Parameter>) -> Option<()> {
        while !self.at(&TokenKind::RParen) {
            let rest = self.at_dots();
            if rest {
                self.dots();
            }
            let (name, span) = self.identifier("expected parameter name")?;
            let mut param = Parameter::new(name, None, span);
            param.rest = rest;
            if self.eat(&TokenKind::Colon).is_some() {
                let mut of = self.type_ref()?;
                if rest {
                    of.name = format!("List<{}>", of.name);
                }
                param.ty = Some(of);
            } else if rest {
                self.errors.push(Diagnostic::error(
                    "E191",
                    format!("`{}` needs a type", param.name),
                    span,
                ));
            }
            if self.eat(&TokenKind::Equal).is_some() {
                param.default = Some(self.expression()?);
            }
            let optional = params.iter().any(|p| p.default.is_some());
            if params.iter().any(|p| p.rest) || optional && param.default.is_none() && !rest {
                self.errors.push(Diagnostic::error(
                    "E190",
                    "parameters with a default value come after the others, and `...` comes last",
                    span,
                ));
            }
            params.push(param);
            if self.eat(&TokenKind::Comma).is_none() {
                break;
            }
        }
        self.expect(&TokenKind::RParen, "E102", "expected `)`")?;
        Some(())
    }

    /// `a, b` as one value, where a statement ends after it.
    pub(super) fn values(&mut self) -> Option<Expr> {
        let first = self.expression()?;
        if !self.at(&TokenKind::Comma) {
            return Some(first);
        }
        let mut items = vec![first];
        while self.eat(&TokenKind::Comma).is_some() {
            items.push(self.expression()?);
        }
        self.tuple(items)
    }

    pub(super) fn tuple(&mut self, items: Vec<Expr>) -> Option<Expr> {
        let span = items[0].span().join(items[items.len() - 1].span());
        if !(2..=6).contains(&items.len()) {
            self.errors.push(Diagnostic::error(
                "E193",
                "a tuple has 2 to 6 values; use a struct or a list for more",
                span,
            ));
            return None;
        }
        Some(call(format!("Tuple{}", items.len()), items, span))
    }

    /// `let a, b = f()` after the first name: several statements.
    pub(super) fn unpack(&mut self, first: String, mutable: bool, start: Span) -> Option<Stmt> {
        let mut names = vec![first];
        while self.eat(&TokenKind::Comma).is_some() {
            names.push(self.identifier("expected variable name")?.0);
        }
        self.expect(&TokenKind::Equal, "E110", "expected `=`")?;
        let value = self.values()?;
        let span = start.join(value.span());
        self.line_end();
        let whole = self.hidden("tuple");
        for (i, own) in names.iter().enumerate() {
            if own != "_" {
                let part = member(name(whole.clone(), span), format!("item{i}"));
                self.after.push(variable(own, None, part, mutable, span));
            }
        }
        Some(variable(&whole, None, value, false, span))
    }

    /// `a, b = b, a` after the first place.
    pub(super) fn assign_many(&mut self, first: Expr) -> Option<Stmt> {
        let mut places = vec![first];
        while self.eat(&TokenKind::Comma).is_some() {
            places.push(self.expression()?);
        }
        self.expect(&TokenKind::Equal, "E110", "expected `=`")?;
        let value = self.values()?;
        let span = places[0].span().join(value.span());
        self.line_end();
        let whole = self.hidden("tuple");
        for (i, target) in places.into_iter().enumerate() {
            self.after.push(Stmt::Assign {
                target,
                value: member(name(whole.clone(), span), format!("item{i}")),
                span,
            });
        }
        Some(variable(&whole, None, value, false, span))
    }

    pub(super) fn hidden(&mut self, start: &str) -> String {
        self.count += 1;
        format!("agi_{start}_at_{}", self.count)
    }

    /// `x in xs`, and `1 < x < 5` as `1 < x and x < 5`.
    pub(super) fn contains(&mut self, item: Expr, negated: bool) -> Option<Expr> {
        let object = self.bit_or()?;
        let span = item.span().join(object.span());
        let found = call("@contains", vec![object, item], span);
        Some(match negated {
            false => found,
            true => Expr::Unary {
                op: UnaryOp::Not,
                operand: Box::new(found),
                span,
            },
        })
    }

    pub(super) fn chained(&mut self, left: Expr, op: BinaryOp, right: Expr) -> Option<Expr> {
        let (middle, before) = match &left {
            Expr::Binary {
                op: before,
                right: middle,
                ..
            } if is_order(*before) && is_order(op) => (middle.as_ref().clone(), left.clone()),
            Expr::Binary {
                op: BinaryOp::And,
                right: last,
                ..
            } if is_order(op) => match last.as_ref() {
                Expr::Binary {
                    op: before,
                    right: middle,
                    ..
                } if is_order(*before) => (middle.as_ref().clone(), left.clone()),
                _ => return Some(binary(left, op, right)),
            },
            _ => return Some(binary(left, op, right)),
        };
        fn simple(e: &Expr) -> bool {
            match e {
                Expr::Call { .. } | Expr::Lambda(_) => false,
                Expr::MemberAccess { object, .. } => simple(object),
                Expr::Index { object, index, .. } => simple(object) && simple(index),
                Expr::Binary { left, right, .. } => simple(left) && simple(right),
                _ => true,
            }
        }
        if !simple(&middle) {
            self.errors.push(Diagnostic::error(
                "E194",
                "store the value in the middle in a variable first",
                middle.span(),
            ));
        }
        Some(binary(before, BinaryOp::And, binary(middle, op, right)))
    }

    /// One pattern of a `match` line, with `|` between several.
    pub(super) fn match_pattern(&mut self) -> Option<MatchPattern> {
        let mut patterns = vec![self.one_pattern()?];
        while self.eat(&TokenKind::Pipe).is_some() {
            patterns.push(self.one_pattern()?);
        }
        Some(match patterns.len() {
            1 => patterns.remove(0),
            _ => MatchPattern::Any(patterns),
        })
    }

    fn one_pattern(&mut self) -> Option<MatchPattern> {
        let TokenKind::Identifier(first) = self.current().kind.clone() else {
            // Not `bit_or`, where `|` would join the numbers.
            return Some(MatchPattern::Value(self.additive()?));
        };
        let start = self.current().span;
        if first == "_" {
            self.advance();
            return Some(MatchPattern::Wildcard { span: start });
        }
        if self.peek(1) != Some(&TokenKind::Dot) {
            return Some(MatchPattern::Value(self.additive()?));
        }
        self.advance();
        self.advance();
        let (variant, end) = self.identifier("expected enum variant")?;
        if self.eat(&TokenKind::LParen).is_none() {
            return Some(MatchPattern::EnumVariant {
                enum_name: first,
                variant,
                span: start.join(end),
            });
        }
        let mut names = vec![];
        while !self.at(&TokenKind::RParen) {
            names.push(self.identifier("expected a name for the value")?.0);
            if self.eat(&TokenKind::Comma).is_none() {
                break;
            }
        }
        let end = self
            .expect(&TokenKind::RParen, "E122", "expected `)`")?
            .span;
        Some(MatchPattern::Data {
            enum_name: first,
            variant,
            names,
            span: start.join(end),
        })
    }

    pub(super) fn enum_item(&mut self) -> Option<Item> {
        let start = self
            .expect(&TokenKind::Enum, "E165", "expected `enum`")?
            .span
            .start;
        let (name, _) = self.identifier("expected enum name")?;
        let type_params = self.type_params()?;
        self.expect(&TokenKind::Colon, "E166", "expected `:`")?;
        self.expect(&TokenKind::Newline, "E167", "expected newline")?;
        self.expect(&TokenKind::Indent, "E168", "expected indented enum body")?;
        let mut variants = vec![];
        let mut methods = vec![];
        while !self.at(&TokenKind::Dedent) && !self.at(&TokenKind::Eof) {
            if self.eat(&TokenKind::Newline).is_some() {
                continue;
            }
            if self.at(&TokenKind::Fn) {
                let own = self.current().span;
                methods.push(self.class_function(&name, own)?);
                continue;
            }
            let (variant, span) = self.identifier("expected enum variant")?;
            let mut types = vec![];
            if self.eat(&TokenKind::LParen).is_some() {
                while !self.at(&TokenKind::RParen) {
                    // `Circle(radius: f64)` may name its values.
                    if self.peek(1) == Some(&TokenKind::Colon) {
                        self.identifier("expected a name")?;
                        self.advance();
                    }
                    types.push(self.type_ref()?);
                    if self.eat(&TokenKind::Comma).is_none() {
                        break;
                    }
                }
                self.expect(&TokenKind::RParen, "E122", "expected `)`")?;
            }
            self.line_end();
            variants.push((variant, types, span));
        }
        let end = self
            .expect(&TokenKind::Dedent, "E169", "expected end of enum body")
            .map(|t| t.span.end)
            .unwrap_or(start);
        let span = self.span(start, end);
        let plain = type_params.is_empty()
            && methods.is_empty()
            && variants.iter().all(|(_, types, _)| types.is_empty());
        if plain {
            let variants = variants
                .into_iter()
                .map(|(name, _, span)| EnumVariant { name, span })
                .collect();
            return Some(Item::Enum(EnumDecl {
                name,
                variants,
                span,
            }));
        }
        Some(Item::Data(DataEnum {
            name,
            type_params,
            variants,
            methods,
            span,
        }))
    }

    /// `interface Shape:` with the first lines of its methods.
    pub(super) fn interface_item(&mut self) -> Option<Item> {
        let start = self.advance().span;
        let (own, _) = self.identifier("expected a name")?;
        let type_params = self.type_params()?;
        self.expect(&TokenKind::Colon, "E160", "expected `:`")?;
        self.expect(&TokenKind::Newline, "E161", "expected newline")?;
        self.expect(&TokenKind::Indent, "E162", "expected indented methods")?;
        let mut fields = vec![];
        while !self.at(&TokenKind::Dedent) && !self.at(&TokenKind::Eof) {
            if self.eat(&TokenKind::Newline).is_some() {
                continue;
            }
            self.expect(&TokenKind::Fn, "E100", "expected `fn`")?;
            let (method, span) = self.identifier("expected function name")?;
            self.expect(&TokenKind::LParen, "E101", "expected `(`")?;
            let mut params = vec![];
            self.parameters(&mut params)?;
            params.retain(|p| p.name != "self");
            let mut types = vec![];
            for param in params {
                let Some(of) = param.ty else {
                    self.errors.push(Diagnostic::error(
                        "E191",
                        format!("`{}` needs a type", param.name),
                        param.span,
                    ));
                    return None;
                };
                types.push(of.name);
            }
            let result = match self.eat(&TokenKind::Arrow).is_some() {
                true => self.type_ref()?.name,
                false => "void".into(),
            };
            self.line_end();
            fields.push(StructField {
                name: method,
                ty: ty(format!("fn({})->{result}", types.join(",")), span),
                count: 0,
                span,
            });
        }
        let end = self
            .expect(&TokenKind::Dedent, "E164", "expected end of the methods")?
            .span;
        Some(Item::Struct(StructDecl {
            name: own,
            type_params,
            fields,
            kind: StructKind::Interface,
            span: start.join(end),
        }))
    }

    /// `extern "m" fn cbrt(x: f64) -> f64`
    pub(super) fn extern_item(&mut self) -> Option<Item> {
        let start = self.advance().span;
        let library = match self.current().kind.clone() {
            TokenKind::String(library) => {
                self.advance();
                library
            }
            _ => String::new(),
        };
        self.expect(&TokenKind::Fn, "E100", "expected `fn`")?;
        let (own, _) = self.identifier("expected function name")?;
        self.expect(&TokenKind::LParen, "E101", "expected `(`")?;
        let mut params = vec![];
        self.parameters(&mut params)?;
        let result = match self.eat(&TokenKind::Arrow).is_some() {
            true => self.type_ref()?,
            false => ty("void", start),
        };
        self.line_end();
        let mut f = function(own, params, result, vec![]);
        f.span = start;
        Some(Item::Extern(ExternDecl {
            function: f,
            library,
        }))
    }
}

fn is_order(op: BinaryOp) -> bool {
    use BinaryOp as Op;
    matches!(
        op,
        Op::Less | Op::LessEqual | Op::Greater | Op::GreaterEqual
    )
}
