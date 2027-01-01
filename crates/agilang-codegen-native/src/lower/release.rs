//! Loops whose turns can give back their memory at the end of each turn.
//!
//! Memory that a function makes is normally released when the function
//! returns. A loop that builds a large value in every turn then holds all of
//! them until the end. When nothing made in a turn can be reached after it,
//! the turn's memory goes at the end of the turn (and before `break` and
//! `continue`).
//!
//! The rule is conservative. A turn's memory could stay reachable through:
//! - an assignment of a value that is not a plain number to a variable, or a
//!   place inside a variable, that does not belong to the turn;
//! - a call that gets such an outside value (it could keep the new value in
//!   it, or grow it with new memory);
//! - a function that uses variables outside functions;
//! - tasks, coroutines and throws, whose values outlive the turn.
//!
//! A variable belongs to the turn when it is declared in the loop's body with
//! a value that refers to nothing outside the turn. The loop's own variable
//! refers to the list it walks, which is outside.

use agilang_ir::{HirExpr, HirProgram, HirStmt};
use agilang_types::Type;
use std::collections::HashSet;

/// Numbers, truth values and enum values hold no memory.
fn plain(ty: &Type) -> bool {
    ty.is_numeric() || matches!(ty, Type::Bool | Type::Enum(_))
}

/// Functions that read or write variables outside functions that are not
/// plain numbers, or call one that does. Methods are named `Class__method`.
pub(crate) fn global_users(program: &HirProgram) -> HashSet<String> {
    let globals: HashSet<&str> = program
        .globals
        .iter()
        .filter(|g| !plain(&g.ty))
        .map(|g| g.name.as_str())
        .collect();
    let mut users: HashSet<String> = HashSet::new();
    loop {
        let before = users.len();
        for function in &program.functions {
            if users.contains(&function.name) {
                continue;
            }
            let mut uses = false;
            super::walk(&function.body, &mut |e| match e {
                HirExpr::Identifier(name, ..) if globals.contains(name.as_str()) => uses = true,
                HirExpr::Call { callee, .. } if users.contains(super::callee_name(callee)) => {
                    uses = true;
                }
                _ => {}
            });
            if uses {
                users.insert(function.name.clone());
            }
        }
        if users.len() == before {
            return users;
        }
    }
}

struct Check<'a> {
    /// Variables of the turn.
    inner: HashSet<&'a str>,
    users: &'a HashSet<String>,
    quiet: &'a HashSet<String>,
    used_quiet: bool,
    globals: HashSet<&'a str>,
    ok: bool,
}

/// The variable a place starts from: `a` for `a`, `a[i]`, `a.b[c]`.
fn root(e: &HirExpr) -> Option<&str> {
    match e {
        HirExpr::Identifier(name, ..) => Some(name),
        HirExpr::Index { object, .. } | HirExpr::MemberAccess { object, .. } => root(object),
        _ => None,
    }
}

impl<'a> Check<'a> {
    /// Whether the value could refer to memory outside the turn.
    fn outside(&self, e: &'a HirExpr) -> bool {
        let mut found = false;
        super::walk_expr(e, &mut |x| {
            if let HirExpr::Identifier(name, ty, _) = x {
                if !plain(ty) && !self.inner.contains(name.as_str()) {
                    found = true;
                }
            }
        });
        found
    }

    fn expr(&mut self, e: &'a HirExpr) {
        super::walk_expr(e, &mut |x| match x {
            HirExpr::Call { callee, args, .. } => {
                let name = super::callee_name(callee);
                // It stores nothing anywhere (escape.rs): it can neither
                // keep a turn value nor grow an outside one.
                if self.quiet.contains(name) {
                    self.used_quiet = true;
                    return;
                }
                // A `try` whose body only sets variables around it: the
                // error and what the body made belong to the turn. The
                // boxes are the turn's own (or checked where written back).
                if matches!(name, "@try" | "@closure") {
                    let body = match (name, args.first()) {
                        ("@closure", Some(HirExpr::Identifier(f, ..))) => Some(f.as_str()),
                        (
                            "@try",
                            Some(HirExpr::Call {
                                callee: c,
                                args: parts,
                                ..
                            }),
                        ) if super::callee_name(c) == "@closure" => match parts.first() {
                            Some(HirExpr::Identifier(f, ..)) => Some(f.as_str()),
                            _ => None,
                        },
                        _ => None,
                    };
                    if body.is_some_and(|f| self.quiet.contains(&format!("try:{f}"))) {
                        self.used_quiet = true;
                        if name == "@closure" {
                            for arg in &args[1..] {
                                // A box of a number only ever holds numbers.
                                let numbers =
                                    matches!(arg.ty(), Type::Pointer(inner) if plain(inner));
                                if !plain(arg.ty()) && !numbers && self.outside_shallow(arg) {
                                    self.ok = false;
                                }
                            }
                        }
                        return;
                    }
                }
                if self.users.contains(name)
                    || matches!(name, "@throw" | "@closure" | "@call" | "@try" | "")
                    || name.starts_with("co_")
                    || name.starts_with("region_")
                    || name.starts_with("task_")
                    || name.starts_with("hw_")
                {
                    self.ok = false;
                }
                for arg in args {
                    if matches!(name, "len" | "print") {
                        continue;
                    }
                    if !plain(arg.ty()) && self.outside_shallow(arg) {
                        self.ok = false;
                    }
                }
            }
            HirExpr::Identifier(name, ty, _)
                if !plain(ty) && self.globals.contains(name.as_str()) =>
            {
                self.ok = false;
            }
            _ => {}
        });
    }

    /// An argument that is or leads to an outside variable (a call inside it
    /// is checked on its own).
    /// Text cannot be changed, so a call cannot store new memory in it.
    fn outside_shallow(&self, e: &HirExpr) -> bool {
        match e {
            HirExpr::Identifier(name, ty, _) => {
                !plain(ty) && *ty != Type::String && !self.inner.contains(name.as_str())
            }
            HirExpr::Index { object, .. } | HirExpr::MemberAccess { object, .. } => {
                self.outside_shallow(object)
            }
            HirExpr::Binary { left, right, .. } => {
                self.outside_shallow(left) || self.outside_shallow(right)
            }
            _ => false,
        }
    }

    fn body(&mut self, body: &'a [HirStmt]) {
        for stmt in body {
            if !self.ok {
                return;
            }
            match stmt {
                HirStmt::Let {
                    name, ty, value, ..
                } => {
                    self.expr(value);
                    let ty = if *ty == Type::Unknown { value.ty() } else { ty };
                    if plain(ty) || !self.outside(value) {
                        self.inner.insert(name);
                    }
                }
                HirStmt::Assign { target, value, .. } => {
                    self.expr(target);
                    self.expr(value);
                    let inside = root(target).is_some_and(|r| self.inner.contains(r));
                    if !plain(value.ty()) {
                        // An outside value in a turn variable makes it refer
                        // outside; a turn value in an outside place escapes.
                        if !inside || self.outside(value) {
                            self.ok = false;
                        }
                    }
                }
                HirStmt::Return { value, .. } => {
                    if let Some(v) = value {
                        self.expr(v);
                    }
                }
                HirStmt::Break { .. } | HirStmt::Continue { .. } => {}
                HirStmt::If {
                    condition,
                    then_body,
                    else_body,
                    ..
                } => {
                    self.expr(condition);
                    self.body(then_body);
                    self.body(else_body);
                }
                HirStmt::While {
                    condition, body, ..
                } => {
                    self.expr(condition);
                    self.body(body);
                }
                HirStmt::ForIn {
                    key_name,
                    value_name,
                    iterable,
                    body,
                    ..
                } => {
                    self.expr(iterable);
                    // Elements of a list made in the turn are the turn's.
                    if !self.outside(iterable) {
                        self.inner.insert(key_name);
                        if let Some(v) = value_name {
                            self.inner.insert(v);
                        }
                    }
                    self.body(body);
                }
                HirStmt::Match { subject, arms, .. } => {
                    self.expr(subject);
                    for arm in arms {
                        self.body(&arm.body);
                    }
                }
                HirStmt::Expr(e) => self.expr(e),
            }
        }
    }
}

/// Whether the loop's turns can release their memory. `own` are the loop's
/// variables that hold plain numbers (a counter, an index).
pub(crate) fn releasable<'a>(
    program: &'a HirProgram,
    users: &'a HashSet<String>,
    quiet: &'a HashSet<String>,
    function: &str,
    body: &'a [HirStmt],
    own: &[&'a str],
) -> bool {
    if function.starts_with("agi_inner") {
        return false;
    }
    let mut check = Check {
        inner: own.iter().copied().collect(),
        users,
        quiet,
        used_quiet: false,
        globals: program.globals.iter().map(|g| g.name.as_str()).collect(),
        ok: true,
    };
    check.body(body);
    if check.ok && check.used_quiet && std::env::var_os("AGI_QUIET_REPORT").is_some() {
        eprintln!("quiet turn {function}");
    }
    check.ok
}
