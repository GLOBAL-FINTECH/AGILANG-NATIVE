//! Unique names for the ownership check (AGMEM-016I-07B).
//!
//! Before the check, every variable a function declares gets a name of its
//! own: `a#1`, `a#2`, one per declaration (`let`, parameters, `for` names,
//! `match` names, `catch` names, inner function parameters), and every use
//! refers to the declaration in scope. A variable declared inside a block
//! that shadows an outer one is then a different variable in the check, so
//! the outer one's state survives the block. Names that no declaration in the
//! function introduces (globals, functions) stay as they are. Diagnostics
//! print the name without its number.

use agilang_ast::{Expr, Function, MatchPattern, Stmt};
use std::collections::HashMap;

struct Renamer {
    scopes: Vec<HashMap<String, String>>,
    count: usize,
}

/// The function with every local variable renamed `name#n`.
pub(super) fn unique(function: &Function) -> Function {
    let mut f = function.clone();
    let mut r = Renamer {
        scopes: vec![HashMap::new()],
        count: 0,
    };
    r.function(&mut f);
    f
}

/// The name as written, for messages.
pub(super) fn plain(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    let mut chars = message.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '#' && chars.peek().is_some_and(|d| d.is_ascii_digit()) {
            while chars.peek().is_some_and(|d| d.is_ascii_digit()) {
                chars.next();
            }
            continue;
        }
        out.push(c);
    }
    out
}

impl Renamer {
    fn declare(&mut self, name: &mut String) {
        self.count += 1;
        let unique = format!("{name}#{}", self.count);
        self.scopes
            .last_mut()
            .expect("scope")
            .insert(name.clone(), unique.clone());
        *name = unique;
    }

    fn lookup(&self, name: &mut String) {
        for scope in self.scopes.iter().rev() {
            if let Some(u) = scope.get(name.as_str()) {
                *name = u.clone();
                return;
            }
        }
    }

    fn function(&mut self, f: &mut Function) {
        self.scopes.push(HashMap::new());
        for p in &mut f.params {
            if let Some(d) = &mut p.default {
                self.expr(d);
            }
            self.declare(&mut p.name);
        }
        self.block(&mut f.body);
        self.scopes.pop();
    }

    fn block(&mut self, body: &mut [Stmt]) {
        self.scopes.push(HashMap::new());
        for s in body.iter_mut() {
            self.stmt(s);
        }
        self.scopes.pop();
    }

    fn stmt(&mut self, s: &mut Stmt) {
        match s {
            Stmt::Let { name, value, .. } => {
                self.expr(value);
                self.declare(name);
            }
            Stmt::Assign { target, value, .. } => {
                self.expr(value);
                self.expr(target);
            }
            Stmt::Return { value, .. } => {
                if let Some(v) = value {
                    self.expr(v);
                }
            }
            Stmt::Break { .. } | Stmt::Continue { .. } => {}
            Stmt::If {
                condition,
                then_body,
                else_body,
                ..
            } => {
                self.expr(condition);
                self.block(then_body);
                self.block(else_body);
            }
            Stmt::Match { subject, arms, .. } => {
                self.expr(subject);
                for arm in arms {
                    self.scopes.push(HashMap::new());
                    if let MatchPattern::Data { names, .. } = &mut arm.pattern {
                        for n in names.iter_mut() {
                            self.declare(n);
                        }
                    }
                    if let Some(g) = &mut arm.guard {
                        self.expr(g);
                    }
                    self.block(&mut arm.body);
                    self.scopes.pop();
                }
            }
            Stmt::While {
                condition, body, ..
            } => {
                self.expr(condition);
                self.block(body);
            }
            Stmt::ForIn {
                key_name,
                value_name,
                iterable,
                body,
                ..
            } => {
                self.expr(iterable);
                self.scopes.push(HashMap::new());
                self.declare(key_name);
                if let Some(v) = value_name {
                    self.declare(v);
                }
                self.block(body);
                self.scopes.pop();
            }
            Stmt::Expr(e) => self.expr(e),
            Stmt::Try {
                body,
                catch,
                finally,
                ..
            } => {
                self.block(body);
                if let Some((name, lines)) = catch {
                    self.scopes.push(HashMap::new());
                    if let Some(n) = name {
                        self.declare(n);
                    }
                    self.block(lines);
                    self.scopes.pop();
                }
                self.block(finally);
            }
        }
    }

    fn expr(&mut self, e: &mut Expr) {
        match e {
            Expr::Identifier(name, _) => self.lookup(name),
            Expr::Lambda(f) => self.function(f),
            Expr::Named(_, v, _) => self.expr(v),
            Expr::Integer(..) | Expr::Float(..) | Expr::String(..) | Expr::Bool(..) => {}
            Expr::ListLiteral(items, _) => items.iter_mut().for_each(|i| self.expr(i)),
            Expr::ObjectLiteral(fields, _) => fields.iter_mut().for_each(|(_, v)| self.expr(v)),
            Expr::MemberAccess { object, .. } => self.expr(object),
            Expr::Index { object, index, .. } => {
                self.expr(object);
                self.expr(index);
            }
            Expr::Call { callee, args, .. } => {
                // A called name is a function unless a local has it.
                self.expr(callee);
                args.iter_mut().for_each(|a| self.expr(a));
            }
            Expr::Binary { left, right, .. } => {
                self.expr(left);
                self.expr(right);
            }
            Expr::Unary { operand, .. } => self.expr(operand),
        }
    }
}
