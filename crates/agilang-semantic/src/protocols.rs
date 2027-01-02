//! What lists, maps and other objects can do because of the methods they have:
//!
//! | Method | Gives |
//! | --- | --- |
//! | `place(i) -> ptr<T>` | `x[i]`, also as a place to change |
//! | `put(i, v)` | `x[i] = v` when that may add an element |
//! | `next_index(i) -> i64`, `item_at(i)` | `for item in x` |
//! | `value_at(i)` | `for key, value in x` |
//! | `to_text() -> string` | `print(x)` and `f"{x}"` |
//! | `equals(y) -> bool`, `plus(y)` | `x == y`, `x + y` |

use super::*;
use generics::type_name;

fn name(text: &str, span: Span) -> Expr {
    Expr::Identifier(text.into(), span)
}

fn method(object: &str, member: &str, args: Vec<Expr>, span: Span) -> Expr {
    Expr::Call {
        callee: Box::new(Expr::MemberAccess {
            object: Box::new(name(object, span)),
            member: member.into(),
            span,
        }),
        args,
        span,
    }
}

fn number(value: i64, span: Span) -> Expr {
    Expr::Integer(value, span)
}

fn operate(left: Expr, op: BinaryOp, right: Expr) -> Expr {
    let span = left.span();
    Expr::Binary {
        left: Box::new(left),
        op,
        right: Box::new(right),
        span,
    }
}

fn variable(to: &str, ty: Option<&str>, value: Expr) -> Stmt {
    let span = value.span();
    Stmt::Let {
        name: to.into(),
        ty: ty.map(|name| TypeRef {
            name: name.into(),
            span,
        }),
        value,
        mutable: true,
        span,
    }
}

impl Analyser {
    pub(super) fn field_type(&mut self, class: &str, member: &str) -> Option<Type> {
        let decl = self.struct_defs.get(class)?;
        let ty = decl
            .fields
            .iter()
            .find(|f| f.name == member)?
            .ty
            .name
            .clone();
        let array = decl.fields.iter().any(|f| f.name == member && f.count > 0);
        let ty = self.resolve_known_type_name(&ty);
        // An array in a struct is used through the address of its first
        // element, as in C.
        Some(match array {
            true => Type::Pointer(Box::new(ty)),
            false => ty,
        })
    }

    /// One statement of a program can become several.
    pub(super) fn analyse_lines(&mut self, stmt: &Stmt) -> Vec<HirStmt> {
        let waiting = std::mem::take(&mut self.nested.before);
        let mut lines = match stmt {
            Stmt::Try {
                body,
                catch,
                finally,
                span,
            } => self.analyse_try(body, catch, finally, *span),
            Stmt::Match {
                subject,
                arms,
                span,
            } => match self.match_lines(subject, arms, *span) {
                Some(lines) => lines.iter().flat_map(|s| self.analyse_lines(s)).collect(),
                None => self.analyse_stmt(stmt).into_iter().collect(),
            },
            // A function with a name can call itself, so the name comes first.
            Stmt::Let {
                name,
                value: Expr::Lambda(function),
                span,
                ..
            } if !function.name.is_empty() => self.inner_function(name, function, *span),
            Stmt::ForIn {
                key_name,
                value_name,
                iterable,
                body,
                span,
            } => match self.object_loop(key_name, value_name.as_deref(), iterable, body, *span) {
                Some(stmt) => self.analyse_stmt(&stmt).into_iter().collect(),
                None => self.analyse_stmt(stmt).into_iter().collect(),
            },
            _ => self.analyse_stmt(stmt).into_iter().collect(),
        };
        let mut out = std::mem::replace(&mut self.nested.before, waiting);
        out.append(&mut lines);
        out
    }

    fn inner_function(&mut self, own: &str, function: &Function, span: Span) -> Vec<HirStmt> {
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
        let ty = Type::Function(FunctionType {
            params,
            ret: Box::new(ret),
        });
        self.declare(Symbol {
            name: own.into(),
            kind: SymbolKind::Local,
            ty: ty.clone(),
            span,
            mutable: true,
        });
        let own = self.hir_name(own);
        let Some(value) = self.analyse_lambda(function, None) else {
            return vec![];
        };
        vec![
            HirStmt::Let {
                name: own.clone(),
                ty: ty.clone(),
                value: special("@zero", vec![], ty.clone(), span),
                mutable: true,
                span,
            },
            HirStmt::Assign {
                target: HirExpr::Identifier(own, ty, span),
                value,
                span,
            },
        ]
    }

    /// `for` over whole numbers, text and objects, written as `while`.
    fn object_loop(
        &mut self,
        key: &str,
        value: Option<&str>,
        iterable: &Expr,
        body: &[Stmt],
        span: Span,
    ) -> Option<Stmt> {
        let id = self.nested.number();
        let (it, at) = (format!("agi_it_{id}"), format!("agi_at_{id}"));
        let mut lines = vec![];
        let mut inside = vec![];
        let mut condition = Expr::Bool(true, span);
        let range = match iterable {
            Expr::Call { callee, args, .. } if self.lookup("range").is_none() => {
                matches!(callee.as_ref(), Expr::Identifier(name, _) if name == "range")
                    .then_some(args.as_slice())
            }
            _ => None,
        };
        let next = |step: Expr| Stmt::Assign {
            target: name(&at, span),
            value: operate(name(&at, span), BinaryOp::Add, step),
            span,
        };
        if let Some(range) = range {
            let (from, to) = match range {
                [to] => (number(0, span), to.clone()),
                [from, to, ..] => (from.clone(), to.clone()),
                [] => (number(0, span), number(0, span)),
            };
            if !(1..=3).contains(&range.len()) || value.is_some() {
                self.errors.push(Diagnostic::error(
                    "E2025",
                    "use `for i in range(end)`, `range(start, end)` or `range(start, end, step)`",
                    span,
                ));
            }
            lines.push(variable(&at, Some("i64"), from));
            lines.push(variable(&it, Some("i64"), to));
            condition = operate(name(&at, span), BinaryOp::Less, name(&it, span));
            inside.push(variable(key, None, name(&at, span)));
            if let [_, _, step] = range {
                let by = format!("agi_by_{id}");
                lines.push(variable(&by, Some("i64"), step.clone()));
                let up = operate(name(&by, span), BinaryOp::Greater, number(0, span));
                let down = operate(name(&by, span), BinaryOp::Less, number(0, span));
                let above = operate(name(&at, span), BinaryOp::Greater, name(&it, span));
                condition = operate(
                    operate(up, BinaryOp::And, condition),
                    BinaryOp::Or,
                    operate(down, BinaryOp::And, above),
                );
                inside.push(next(name(&by, span)));
            } else {
                inside.push(next(number(1, span)));
            }
        } else {
            let guess = self.guessed_list(iterable);
            let reported = self.errors.len();
            let waiting = std::mem::take(&mut self.nested.before);
            let found = self.analyse_expr(iterable, guess.as_ref());
            self.nested.before = waiting;
            self.errors.truncate(reported);
            let mut ty = found?.ty().clone();
            let mut iterable = iterable.clone();
            if ty == Type::String {
                iterable = Expr::Call {
                    callee: Box::new(Expr::MemberAccess {
                        object: Box::new(iterable),
                        member: "chars".into(),
                        span,
                    }),
                    args: vec![],
                    span,
                };
                ty = self.analyse_expr(&iterable, None)?.ty().clone();
            }
            let Type::Struct(class) = &ty else {
                return None;
            };
            self.available(&format!("{class}__next_index"))?;
            let pairs = self.available(&format!("{class}__value_at")).is_some();
            lines.push(variable(&it, Some(&type_name(&ty)), iterable));
            lines.push(variable(&at, Some("i64"), number(-1, span)));
            let after = operate(name(&at, span), BinaryOp::Add, number(1, span));
            inside.push(Stmt::Assign {
                target: name(&at, span),
                value: method(&it, "next_index", vec![after], span),
                span,
            });
            inside.push(Stmt::If {
                condition: operate(name(&at, span), BinaryOp::Less, number(0, span)),
                then_body: vec![Stmt::Break { span }],
                else_body: vec![],
                span,
            });
            let item = |member| method(&it, member, vec![name(&at, span)], span);
            match value {
                None => inside.push(variable(key, None, item("item_at"))),
                Some(value) if pairs => {
                    inside.push(variable(key, None, item("item_at")));
                    inside.push(variable(value, None, item("value_at")));
                }
                Some(value) => {
                    inside.push(variable(key, None, name(&at, span)));
                    inside.push(variable(value, None, item("item_at")));
                }
            }
        }
        inside.extend_from_slice(body);
        lines.push(Stmt::While {
            condition,
            body: inside,
            span,
        });
        Some(Stmt::If {
            condition: Expr::Bool(true, span),
            then_body: lines,
            else_body: vec![],
            span,
        })
    }

    /// The type of `["a", "b"]`. Lists of numbers keep their own type.
    pub(super) fn guessed_list(&mut self, value: &Expr) -> Option<Type> {
        let Expr::ListLiteral(items, _) = value else {
            return None;
        };
        let element = match items.first()? {
            Expr::String(..) => Type::String,
            Expr::Bool(..) => Type::Bool,
            first @ (Expr::Call { .. }
            | Expr::Lambda(..)
            | Expr::Identifier(..)
            | Expr::MemberAccess { .. }
            | Expr::Index { .. }
            | Expr::Binary { .. }) => {
                let reported = self.errors.len();
                let found = self.analyse_expr(first, None);
                self.errors.truncate(reported);
                found?.ty().clone()
            }
            first @ Expr::ListLiteral(..) => self.guessed_list(first)?,
            _ => return None,
        };
        match element {
            Type::String | Type::Bool | Type::Struct(_) | Type::Enum(_) | Type::Function(_) => {}
            _ => return None,
        }
        let list = self.resolve_known_type_name(&format!("List<{}>", type_name(&element)));
        Some(list).filter(|ty| matches!(ty, Type::Struct(_)))
    }

    fn values(&mut self, items: Vec<&Expr>, ty: &Type, span: Span) -> Option<HirExpr> {
        let mut values = vec![];
        for item in items {
            let value = self.analyse_expr(item, Some(ty))?;
            if !ty.is_compatible(value.ty()) {
                self.errors.push(Diagnostic::error(
                    "E2001",
                    format!("type mismatch: expected `{ty}`, found `{}`", value.ty()),
                    item.span(),
                ));
            }
            values.push(value);
        }
        let pointer = Type::Pointer(Box::new(ty.clone()));
        Some(match values.is_empty() {
            true => HirExpr::Integer(0, pointer, span),
            false => special("@array", values, pointer, span),
        })
    }

    pub(super) fn list_object(&mut self, items: &[Expr], ty: &Type, span: Span) -> Option<HirExpr> {
        let element = self.types_of(Some(ty), "List")?.remove(0);
        let values = self.values(items.iter().collect(), &element, span)?;
        self.object_of(ty, vec![values], items.len(), span)
    }

    /// Whether this is the constructor of the type, which fills its fields.
    pub(super) fn is_constructing(&self, ty: Option<&Type>) -> bool {
        matches!(ty, Some(Type::Struct(class)) if self.nested.function == format!("{class}__new"))
    }

    pub(super) fn map_object(
        &mut self,
        items: &[(String, Expr)],
        ty: &Type,
        span: Span,
    ) -> Option<HirExpr> {
        let types = self.types_of(Some(ty), "Map")?;
        let mut keys = vec![];
        for (key, _) in items {
            keys.push(match (&types[0], key.parse()) {
                (Type::String, _) => Expr::String(key.clone(), span),
                (ty, Ok(value)) if ty.is_integer() => number(value, span),
                _ => name(key, span),
            });
        }
        let keys = self.values(keys.iter().collect(), &types[0], span)?;
        let values = self.values(items.iter().map(|(_, v)| v).collect(), &types[1], span)?;
        self.object_of(ty, vec![keys, values], items.len(), span)
    }

    /// `List__of(new list, values, count)`
    fn object_of(
        &mut self,
        ty: &Type,
        parts: Vec<HirExpr>,
        count: usize,
        span: Span,
    ) -> Option<HirExpr> {
        let Type::Struct(class) = ty else {
            return None;
        };
        let mut args = vec![self.known_call(&format!("{class}__new"), vec![], span)?];
        args.extend(parts);
        args.push(HirExpr::Integer(count as i64, Type::I64, span));
        self.known_call(&format!("{class}__filled"), args, span)
    }

    /// `x[i]` on an object.
    pub(super) fn element_of(
        &mut self,
        object: &HirExpr,
        class: &str,
        index: &Expr,
        span: Span,
    ) -> Option<Option<HirExpr>> {
        let mut place = format!("{class}__place");
        let Type::Function(mut ft) = self.available(&place)?.ty else {
            return None;
        };
        // An object can have elements by name and by number.
        if ft.params.get(1) == Some(&Type::String) {
            let by_number = format!("{class}__place_at");
            if let Some(Type::Function(other)) = self.available(&by_number).map(|s| s.ty) {
                let found = self.analyse_expr(index, None);
                if found.is_some_and(|i| i.ty().is_integer()) {
                    (place, ft) = (by_number, other);
                }
            }
        }
        let Type::Pointer(inner) = ft.ret.as_ref().clone() else {
            return None;
        };
        let call =
            self.analyse_method_call(object.clone(), place, ft, std::slice::from_ref(index), span);
        Some(call.map(|call| HirExpr::Index {
            object: Box::new(call),
            index: Box::new(HirExpr::Integer(0, Type::I64, span)),
            ty: *inner,
            span,
        }))
    }

    /// `x[i] = v` on an object with `put`.
    pub(super) fn put_into(
        &mut self,
        target: &Expr,
        value: &Expr,
        span: Span,
    ) -> Option<Option<HirStmt>> {
        let Expr::Index { object, index, .. } = target else {
            return None;
        };
        let reported = self.errors.len();
        let found = self.analyse_expr(object, None);
        self.errors.truncate(reported);
        let object = found?;
        let Type::Struct(class) = object.ty() else {
            return None;
        };
        let put = format!("{class}__put");
        let Type::Function(ft) = self.available(&put)?.ty else {
            return None;
        };
        let args = [index.as_ref().clone(), value.clone()];
        let call = self.analyse_method_call(object, put, ft, &args, span);
        Some(call.map(HirStmt::Expr))
    }

    /// `text.split(",")`: methods of text are functions named `string__split`.
    pub(super) fn text_method(
        &mut self,
        object: &HirExpr,
        member: &str,
        args: &[Expr],
        span: Span,
    ) -> Option<Option<HirExpr>> {
        let method = format!("string__{member}");
        let Type::Function(ft) = self.available(&method)?.ty else {
            return None;
        };
        // Older calls of the same name can have other arguments.
        if ft.params.len() != args.len() + 1 && self.lookup(member).is_some() {
            return None;
        }
        Some(self.analyse_method_call(object.clone(), method, ft, args, span))
    }

    /// The value as text, for `print`, `f"..."` and `to_string`.
    pub(super) fn text_of(&mut self, value: HirExpr, span: Span) -> Option<HirExpr> {
        let ty = value.ty().clone();
        match &ty {
            Type::String | Type::Error => Some(value),
            Type::Struct(class) => {
                let method = format!("{class}__to_text");
                if self.available(&method).is_some() {
                    return self.known_call(&method, vec![value], span);
                }
                self.errors.push(Diagnostic::error(
                    "E2026",
                    format!("`{ty}` has no text form; give it `fn to_text() -> string`"),
                    span,
                ));
                None
            }
            Type::Unknown | Type::Bool => Some(to_string(value, span)),
            ty if ty.is_numeric() => Some(to_string(value, span)),
            _ => {
                self.errors.push(Diagnostic::error(
                    "E2026",
                    format!("`{ty}` has no text form"),
                    span,
                ));
                None
            }
        }
    }

    /// Lets `print` show objects.
    pub(super) fn printable(&mut self, mut call: HirExpr) -> Option<HirExpr> {
        if let HirExpr::Call { callee, args, .. } = &mut call {
            if matches!(callee.as_ref(), HirExpr::Identifier(name, _, _) if name == "print") {
                for arg in args {
                    if matches!(arg.ty(), Type::Struct(_)) {
                        *arg = self.text_of(arg.clone(), arg.span())?;
                    }
                }
            }
        }
        Some(call)
    }

    pub(super) fn object_operator(
        &mut self,
        left: &HirExpr,
        op: BinaryOp,
        right: &HirExpr,
        span: Span,
    ) -> Option<Option<HirExpr>> {
        let both_text = left.ty() == &Type::String && right.ty() == &Type::String;
        let compare = match op {
            BinaryOp::Less => HirBinaryOp::Less,
            BinaryOp::LessEqual => HirBinaryOp::LessEqual,
            BinaryOp::Greater => HirBinaryOp::Greater,
            BinaryOp::GreaterEqual => HirBinaryOp::GreaterEqual,
            _ => HirBinaryOp::Equal,
        };
        let binary = |left: HirExpr, op, right: HirExpr| HirExpr::Binary {
            left: Box::new(left),
            op,
            right: Box::new(right),
            ty: Type::Bool,
            span,
        };
        if both_text && compare != HirBinaryOp::Equal {
            self.available("text_order")?;
            let order = self.known_call("text_order", vec![left.clone(), right.clone()], span)?;
            let zero = HirExpr::Integer(0, Type::I64, span);
            return Some(Some(binary(order, compare, zero)));
        }
        let Type::Struct(class) = left.ty() else {
            return None;
        };
        if left.ty() != right.ty() {
            return None;
        }
        let member = match op {
            BinaryOp::Add => "plus",
            BinaryOp::Equal | BinaryOp::NotEqual => "equals",
            _ => return None,
        };
        let method = format!("{class}__{member}");
        self.available(&method)?;
        let call = self.known_call(&method, vec![left.clone(), right.clone()], span)?;
        Some(Some(match op {
            BinaryOp::NotEqual => binary(
                call,
                HirBinaryOp::Equal,
                HirExpr::Bool(false, Type::Bool, span),
            ),
            _ => call,
        }))
    }

    /// Calls that depend on the type of their argument.
    pub(super) fn compile_time_call(
        &mut self,
        function: &str,
        args: &[Expr],
        span: Span,
    ) -> Option<Option<HirExpr>> {
        let [arg] = args else {
            return None;
        };
        match function {
            "to_text" => {
                let guess = self.guessed_list(arg);
                let value = self.analyse_expr(arg, guess.as_ref())?;
                Some(self.text_of(value, span))
            }
            // A number that equal values share.
            "hash_of" => {
                let value = self.analyse_expr(arg, None)?;
                let ty = value.ty().clone();
                let (function, value) = match ty {
                    Type::String => ("text_hash", value),
                    Type::F64 | Type::F32 => {
                        let ty = self.lookup("float_bits")?.ty.clone();
                        let bits = HirExpr::Call {
                            callee: Box::new(HirExpr::Identifier("float_bits".into(), ty, span)),
                            args: vec![value],
                            ty: Type::I64,
                            span,
                        };
                        ("number_hash", bits)
                    }
                    ty if ty.is_integer() || ty == Type::Bool => ("number_hash", value),
                    ty => {
                        self.errors.push(Diagnostic::error(
                            "E2027",
                            format!("`{ty}` cannot be a key; use text or a number"),
                            span,
                        ));
                        return Some(Some(HirExpr::Integer(0, Type::I64, span)));
                    }
                };
                Some(self.known_call(function, vec![value], span))
            }
            "zero_of" => {
                let Expr::Identifier(name, at) = arg else {
                    return None;
                };
                let ty = self.resolve_type_ref(&TypeRef {
                    name: name.clone(),
                    span: *at,
                });
                Some(Some(special("@zero", vec![], ty, span)))
            }
            // Memory that is released like text and lists.
            "own_alloc" => {
                let size = self.analyse_expr(arg, Some(&Type::I64))?;
                Some(Some(special("@own", vec![size], any_pointer(), span)))
            }
            _ => None,
        }
    }
}

fn to_string(value: HirExpr, span: Span) -> HirExpr {
    let ty = Type::Function(FunctionType {
        params: vec![Type::Unknown],
        ret: Box::new(Type::String),
    });
    HirExpr::Call {
        callee: Box::new(HirExpr::Identifier("to_string".into(), ty, span)),
        args: vec![value],
        ty: Type::String,
        span,
    }
}
