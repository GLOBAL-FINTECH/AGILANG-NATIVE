//! Calls of a function to itself at the end of a `return`, made a loop:
//!
//! ```text
//! fn fib(n: i64) -> i64:            fn fib(n: i64) -> i64:
//!     if n < 2:                          let total = 0
//!         return n                       while true:
//!     return fib(n - 1) + fib(n - 2)         if n < 2:
//!                                                return total + n
//!                                            let a = fib(n - 1)
//!                                            let next = n - 2
//!                                            total = total + a
//!                                            n = next
//!                                            continue
//! ```
//!
//! `return f(args)` becomes new values for the parameters and another turn,
//! and `return x + f(args)` the same with x added to a running total. What
//! the function computes does not change: the calls happen in the same order
//! (x, then the arguments, then the rest of the work), and whole numbers add
//! in any grouping to the same bits. Only functions that return a whole
//! number, take plain numbers, true/false or pointers, and make no memory
//! (so nothing is given back at each return) are changed, and only returns
//! that are not inside a loop. Recursion then also goes deeper before the
//! stack runs out. `AGILANG_NO_TAIL=1` turns this off.

use super::*;

const TOTAL: &str = "agi_tail_total";

fn whole(ty: &Type) -> bool {
    matches!(
        ty,
        Type::I64
            | Type::I32
            | Type::I16
            | Type::I8
            | Type::U64
            | Type::UIntPtr
            | Type::PhysAddr
            | Type::VirtAddr
            | Type::Handle(_)
            | Type::U32
            | Type::U16
            | Type::U8
    )
}

fn calls_self(e: &HirExpr, name: &str) -> Option<Vec<HirExpr>> {
    match e {
        HirExpr::Call { callee, args, .. } if callee_name(callee) == name => Some(args.clone()),
        _ => None,
    }
}

/// `x + f(args)`: x and the arguments.
fn added_call(e: &HirExpr, name: &str) -> Option<(HirExpr, Vec<HirExpr>)> {
    let HirExpr::Binary {
        left,
        op: HirBinaryOp::Add,
        right,
        ty,
        ..
    } = e
    else {
        return None;
    };
    if !whole(ty) {
        return None;
    }
    calls_self(right, name).map(|args| ((**left).clone(), args))
}

/// Whether some return in the body, outside loops, ends with a self call.
fn has_tail(body: &[HirStmt], name: &str) -> bool {
    body.iter().any(|s| match s {
        HirStmt::Return { value: Some(v), .. } => {
            calls_self(v, name).is_some() || added_call(v, name).is_some()
        }
        HirStmt::If {
            then_body,
            else_body,
            ..
        } => has_tail(then_body, name) || has_tail(else_body, name),
        _ => false,
    })
}

struct Rewrite<'a> {
    function: &'a HirFunction,
    fresh: usize,
}

impl Rewrite<'_> {
    fn total(&self, span: Span) -> HirExpr {
        HirExpr::Identifier(TOTAL.into(), self.function.return_type.clone(), span)
    }

    fn plus_total(&self, value: HirExpr) -> HirExpr {
        let span = value.span();
        HirExpr::Binary {
            left: Box::new(self.total(span)),
            op: HirBinaryOp::Add,
            right: Box::new(value),
            ty: self.function.return_type.clone(),
            span,
        }
    }

    /// New values for the parameters, then another turn.
    fn again(&mut self, added: Option<HirExpr>, args: Vec<HirExpr>, span: Span) -> Vec<HirStmt> {
        let mut out = vec![];
        let mut added_name = None;
        if let Some(x) = added {
            let name = format!("agi_tail_x{}", self.fresh);
            self.fresh += 1;
            out.push(HirStmt::Let {
                name: name.clone(),
                ty: self.function.return_type.clone(),
                value: x,
                mutable: false,
                span,
            });
            added_name = Some(name);
        }
        let mut names = vec![];
        for (param, arg) in self.function.params.iter().zip(args) {
            let name = format!("agi_tail_a{}", self.fresh);
            self.fresh += 1;
            out.push(HirStmt::Let {
                name: name.clone(),
                ty: param.ty.clone(),
                value: arg,
                mutable: false,
                span,
            });
            names.push(name);
        }
        if let Some(name) = added_name {
            let x = HirExpr::Identifier(name, self.function.return_type.clone(), span);
            out.push(HirStmt::Assign {
                target: self.total(span),
                value: self.plus_total(x),
                span,
            });
        }
        for (param, name) in self.function.params.iter().zip(names) {
            out.push(HirStmt::Assign {
                target: HirExpr::Identifier(param.name.clone(), param.ty.clone(), span),
                value: HirExpr::Identifier(name, param.ty.clone(), span),
                span,
            });
        }
        out.push(HirStmt::Continue { span });
        out
    }

    fn body(&mut self, body: &[HirStmt], in_loop: bool) -> Vec<HirStmt> {
        let name = self.function.name.as_str();
        let mut out = vec![];
        for stmt in body {
            match stmt {
                HirStmt::Return {
                    value: Some(v),
                    span,
                } if !in_loop => {
                    if let Some(args) = calls_self(v, name) {
                        out.extend(self.again(None, args, *span));
                    } else if let Some((x, args)) = added_call(v, name) {
                        out.extend(self.again(Some(x), args, *span));
                    } else {
                        out.push(HirStmt::Return {
                            value: Some(self.plus_total(v.clone())),
                            span: *span,
                        });
                    }
                }
                HirStmt::Return {
                    value: Some(v),
                    span,
                } => out.push(HirStmt::Return {
                    value: Some(self.plus_total(v.clone())),
                    span: *span,
                }),
                HirStmt::If {
                    condition,
                    then_body,
                    else_body,
                    span,
                } => out.push(HirStmt::If {
                    condition: condition.clone(),
                    then_body: self.body(then_body, in_loop),
                    else_body: self.body(else_body, in_loop),
                    span: *span,
                }),
                HirStmt::While {
                    condition,
                    body,
                    span,
                } => out.push(HirStmt::While {
                    condition: condition.clone(),
                    body: self.body(body, true),
                    span: *span,
                }),
                HirStmt::ForIn {
                    key_name,
                    value_name,
                    iterable,
                    body,
                    span,
                } => out.push(HirStmt::ForIn {
                    key_name: key_name.clone(),
                    value_name: value_name.clone(),
                    iterable: iterable.clone(),
                    body: self.body(body, true),
                    span: *span,
                }),
                HirStmt::Match { .. } => out.push(stmt.clone()),
                other => out.push(other.clone()),
            }
        }
        out
    }
}

/// The function with its self calls at the end of returns made a loop, or
/// None when it does not qualify.
pub(super) fn tail_loop(function: &HirFunction) -> Option<HirFunction> {
    if std::env::var_os("AGILANG_NO_TAIL").is_some()
        || !whole(&function.return_type)
        || function.is_method()
        || !has_tail(&function.body, &function.name)
    {
        return None;
    }
    let plain = |ty: &Type| {
        whole(ty) || matches!(ty, Type::F64 | Type::F32 | Type::Bool | Type::Pointer(_))
    };
    if !function.params.iter().all(|p| plain(&p.ty)) {
        return None;
    }
    // Returns inside `match` arms are not rewritten; keep such functions.
    let mut matched = false;
    fn any_match(body: &[HirStmt], found: &mut bool) {
        for s in body {
            match s {
                HirStmt::Match { .. } => *found = true,
                HirStmt::If {
                    then_body,
                    else_body,
                    ..
                } => {
                    any_match(then_body, found);
                    any_match(else_body, found);
                }
                HirStmt::While { body, .. } | HirStmt::ForIn { body, .. } => any_match(body, found),
                _ => {}
            }
        }
    }
    any_match(&function.body, &mut matched);
    if matched {
        return None;
    }
    let span = function.span;
    let mut rewrite = Rewrite { function, fresh: 0 };
    let mut turn = rewrite.body(&function.body, false);
    // Falling off the end gives 0, plus the total.
    turn.push(HirStmt::Return {
        value: Some(rewrite.plus_total(HirExpr::Integer(0, function.return_type.clone(), span))),
        span,
    });
    let body = vec![
        HirStmt::Let {
            name: TOTAL.into(),
            ty: function.return_type.clone(),
            value: HirExpr::Integer(0, function.return_type.clone(), span),
            mutable: true,
            span,
        },
        HirStmt::While {
            condition: HirExpr::Bool(true, Type::Bool, span),
            body: turn,
            span,
        },
        HirStmt::Return {
            value: Some(HirExpr::Integer(0, function.return_type.clone(), span)),
            span,
        },
    ];
    Some(HirFunction {
        name: function.name.clone(),
        params: function.params.clone(),
        return_type: function.return_type.clone(),
        body,
        local_symbols: function.local_symbols.clone(),
        span,
    })
}
