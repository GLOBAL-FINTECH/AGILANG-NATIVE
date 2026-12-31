//! Which functions may store memory where code outside them finds it.
//!
//! For each function this finds the parameters behind which it may put memory
//! of its own scope, and whether it may put some behind a global variable. A
//! caller that passes something it made itself loses nothing by that, so it
//! can still release everything when it returns.

use crate::*;
use std::collections::{BTreeSet, HashMap};

/// Number of a parameter, or `GLOBAL`.
type Places = BTreeSet<usize>;
const GLOBAL: usize = usize::MAX;

#[derive(Default, Clone, PartialEq)]
struct Effect {
    stores: Places,
    starts: bool,
    /// It uses global variables that lead to memory, so what it returns may
    /// come from them.
    reads: bool,
}

#[derive(Default, Clone, PartialEq)]
struct Local {
    /// Where the memory it leads to may belong to.
    from: Places,
    /// It may hold memory of the scope, not only text constants, null and
    /// memory that the program manages itself.
    scoped: bool,
}

pub(crate) fn keeping(program: &HirProgram) -> HashSet<String> {
    effects(program)
        .into_iter()
        .filter(|(_, e)| e.starts || !e.stores.is_empty())
        .map(|(name, _)| name.to_string())
        .collect()
}

/// Whether a function that is used as a value of this type may put memory
/// where it is found after the call, not counting its own arguments.
pub(crate) fn values_keep(program: &HirProgram, ty: &FunctionType) -> bool {
    let effects = effects(program);
    program
        .functions
        .iter()
        .filter(|function| is_value(&function.name) && function.return_type == *ty.ret)
        .filter(|function| {
            let params: Vec<&Type> = function.params.iter().map(|p| &p.ty).collect();
            // What the function has captured comes last.
            params.len() == ty.params.len() + 1
                && ty
                    .params
                    .iter()
                    .eq(params[..ty.params.len()].iter().copied())
        })
        .any(|function| {
            let effect = &effects[function.name.as_str()];
            effect.starts || effect.stores.iter().any(|place| *place >= ty.params.len())
        })
}

fn is_value(name: &str) -> bool {
    name.starts_with("agi_inner_") || name.starts_with("agi_value_")
}

fn effects(program: &HirProgram) -> HashMap<&str, Effect> {
    let mut effects: HashMap<&str, Effect> = HashMap::new();
    // Nobody knows which function a value holds.
    let mut values_store_globally = false;
    loop {
        let mut changed = false;
        for function in &program.functions {
            let mut finder = Finder {
                program,
                effects: &effects,
                values_store_globally,
                locals: HashMap::new(),
                effect: Effect::default(),
            };
            for (i, param) in function.params.iter().enumerate() {
                let local = Local {
                    from: [i].into(),
                    scoped: true,
                };
                finder.locals.insert(param.name.clone(), local);
            }
            loop {
                let before = (finder.locals.clone(), finder.effect.clone());
                finder.block(&function.body);
                if before == (finder.locals.clone(), finder.effect.clone()) {
                    break;
                }
            }
            let effect = finder.effect;
            if is_value(&function.name) && effect.stores.contains(&GLOBAL) && !values_store_globally
            {
                values_store_globally = true;
                changed = true;
            }
            if effects.get(function.name.as_str()) != Some(&effect) {
                effects.insert(&function.name, effect);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    effects
}

struct Finder<'a> {
    program: &'a HirProgram,
    effects: &'a HashMap<&'a str, Effect>,
    values_store_globally: bool,
    locals: HashMap<String, Local>,
    effect: Effect,
}

fn callee_name(callee: &HirExpr) -> &str {
    match callee {
        HirExpr::Identifier(name, _, _) => name,
        _ => "",
    }
}

/// The variable that a place begins with, and whether a pointer is followed on
/// the way. Nothing for a place behind a call.
fn root(place: &HirExpr) -> Option<(&str, bool)> {
    match place {
        HirExpr::Identifier(name, _, _) => Some((name, name == "self")),
        HirExpr::MemberAccess { object, .. } => root(object),
        HirExpr::Index { object, .. } => {
            let (name, followed) = root(object)?;
            Some((name, followed || matches!(object.ty(), Type::Pointer(_))))
        }
        HirExpr::Call { callee, args, .. }
            if matches!(callee_name(callee), "@address" | "@ptr") =>
        {
            root(args.first()?)
        }
        _ => None,
    }
}

impl Finder<'_> {
    /// Where the memory behind a value may belong to.
    fn origins(&self, expr: &HirExpr) -> Places {
        let mut out = Places::new();
        match expr {
            HirExpr::Identifier(name, _, _) => match self.locals.get(name) {
                Some(local) => out.extend(&local.from),
                None if self.program.globals.iter().any(|g| g.name == *name) => {
                    out.insert(GLOBAL);
                }
                None => {}
            },
            HirExpr::MemberAccess { object, .. } => out = self.origins(object),
            HirExpr::Index { object, .. } => out = self.origins(object),
            HirExpr::Binary { left, right, .. } => {
                out = self.origins(left);
                out.extend(self.origins(right));
            }
            HirExpr::ObjectLiteral(items, _, _) => {
                items.iter().for_each(|(_, e)| out.extend(self.origins(e)));
            }
            HirExpr::ListLiteral(items, _, _) => {
                items.iter().for_each(|e| out.extend(self.origins(e)));
            }
            HirExpr::Call { callee, args, .. } => {
                let name = callee_name(callee);
                if matches!(name, "@own" | "mem_alloc" | "@size" | "@zero" | "to_string") {
                    return out;
                }
                for arg in args {
                    // Numbers lead nowhere, except the number of a task.
                    if name.starts_with('@') || self.program.holds_memory(arg.ty()) {
                        out.extend(self.origins(arg));
                    }
                }
                if self.effects.get(name).is_some_and(|e| e.reads)
                    && self.program.holds_memory(expr.ty())
                {
                    out.insert(GLOBAL);
                }
            }
            _ => {}
        }
        out
    }

    /// Whether the value may lead to memory of the scope.
    fn scoped(&self, expr: &HirExpr) -> bool {
        if !self.program.holds_memory(expr.ty()) && !matches!(expr, HirExpr::Call { .. }) {
            return false;
        }
        match expr {
            HirExpr::Integer(..)
            | HirExpr::Float(..)
            | HirExpr::Bool(..)
            | HirExpr::String(..)
            | HirExpr::EnumVariant { .. } => false,
            HirExpr::Identifier(name, _, _) => self.locals.get(name).map_or(true, |l| l.scoped),
            HirExpr::ObjectLiteral(items, _, _) => items.iter().any(|(_, e)| self.scoped(e)),
            HirExpr::Binary { left, .. } if matches!(left.ty(), Type::Pointer(_)) => {
                self.scoped(left)
            }
            HirExpr::Call {
                callee, args, ty, ..
            } => match callee_name(callee) {
                "mem_alloc" | "mem_resize" | "@zero" | "@size" | "@function" => false,
                "@ptr" => self.scoped(&args[0]),
                "@if" => self.scoped(&args[1]) || self.scoped(&args[2]),
                _ => self.program.holds_memory(ty),
            },
            _ => true,
        }
    }

    fn store_behind(&mut self, places: Places) {
        self.effect.stores.extend(places);
    }

    fn add_to(&mut self, name: &str, from: Places, scoped: bool) {
        let local = self.locals.entry(name.to_string()).or_default();
        local.from.extend(from);
        local.scoped |= scoped;
    }

    fn assign(&mut self, target: &HirExpr, value: &HirExpr) {
        let scoped = self.scoped(value);
        let from = self.origins(value);
        match root(target) {
            Some((name, followed)) => {
                let name = name.to_string();
                let own = self.locals.contains_key(&name);
                if !own {
                    // A global variable, or something behind it.
                    if scoped {
                        self.effect.stores.insert(GLOBAL);
                    }
                    return;
                }
                if followed && scoped {
                    let behind = self.locals[&name].from.clone();
                    self.store_behind(behind);
                }
                self.add_to(&name, from, scoped);
            }
            None => {
                if scoped {
                    let behind = self.origins(target);
                    self.store_behind(behind);
                }
            }
        }
    }

    fn block(&mut self, body: &[HirStmt]) {
        for stmt in body {
            match stmt {
                HirStmt::Let { name, value, .. } => {
                    self.expr(value);
                    let (from, scoped) = (self.origins(value), self.scoped(value));
                    self.add_to(name, from, scoped);
                }
                HirStmt::Assign { target, value, .. } => {
                    self.expr(target);
                    self.expr(value);
                    self.assign(target, value);
                }
                HirStmt::Expr(value) => self.expr(value),
                HirStmt::Return { value, .. } => {
                    if let Some(value) = value {
                        self.expr(value);
                    }
                }
                HirStmt::If {
                    condition,
                    then_body,
                    else_body,
                    ..
                } => {
                    self.expr(condition);
                    self.block(then_body);
                    self.block(else_body);
                }
                HirStmt::Match { subject, arms, .. } => {
                    self.expr(subject);
                    for arm in arms {
                        self.block(&arm.body);
                    }
                }
                HirStmt::While {
                    condition, body, ..
                } => {
                    self.expr(condition);
                    self.block(body);
                }
                HirStmt::ForIn {
                    key_name,
                    value_name,
                    iterable,
                    body,
                    ..
                } => {
                    self.expr(iterable);
                    let from = self.origins(iterable);
                    for name in [Some(key_name), value_name.as_ref()].into_iter().flatten() {
                        self.add_to(name, from.clone(), true);
                    }
                    self.block(body);
                }
                HirStmt::Break { .. } | HirStmt::Continue { .. } => {}
            }
        }
    }

    /// Everything the arguments lead to may now lead to everything else.
    fn mix(&mut self, args: &[HirExpr]) {
        let mut all = Places::new();
        args.iter().for_each(|a| all.extend(self.origins(a)));
        for arg in args {
            if let Some((name, _)) = root(arg) {
                if self.locals.contains_key(name) {
                    let name = name.to_string();
                    self.add_to(&name, all.clone(), true);
                }
            }
        }
    }

    fn expr(&mut self, expr: &HirExpr) {
        match expr {
            HirExpr::Call { callee, args, .. } => {
                args.iter().for_each(|e| self.expr(e));
                let name = callee_name(callee);
                match name {
                    "@call" | "@try" | "co_resume" | "co_part" => {
                        for arg in args {
                            let behind = self.origins(arg);
                            self.store_behind(behind);
                        }
                        if self.values_store_globally {
                            self.effect.stores.insert(GLOBAL);
                        }
                        self.mix(args);
                    }
                    "@closure" => self.mix(args),
                    "co_new" => self.effect.starts = true,
                    "append" => {
                        // The list of a variable is its own; only one behind a
                        // pointer or a global variable is seen by others.
                        let shared = args.first().filter(|list| {
                            !root(list).is_some_and(|(name, followed)| {
                                !followed && self.locals.contains_key(name)
                            })
                        });
                        if let Some(list) = shared {
                            let behind = self.origins(list);
                            self.store_behind(behind);
                        }
                    }
                    _ => {}
                }
                if name == "co_part" {
                    // The task itself belongs to this scope: whoever gets the
                    // number of the task needs the scope too.
                    self.mix(args);
                }
                let Some(effect) = self.effects.get(name).cloned() else {
                    return;
                };
                self.effect.starts |= effect.starts;
                self.effect.reads |= effect.reads;
                for place in &effect.stores {
                    if *place == GLOBAL {
                        self.effect.stores.insert(GLOBAL);
                    } else if let Some(arg) = args.get(*place) {
                        let behind = self.origins(arg);
                        self.store_behind(behind);
                    }
                }
                if !effect.stores.is_empty() {
                    self.mix(args);
                }
            }
            HirExpr::ListLiteral(items, _, _) => items.iter().for_each(|e| self.expr(e)),
            HirExpr::ObjectLiteral(items, _, _) => items.iter().for_each(|(_, e)| self.expr(e)),
            HirExpr::MemberAccess { object, .. } => self.expr(object),
            HirExpr::Index { object, index, .. } => {
                self.expr(object);
                self.expr(index);
            }
            HirExpr::Binary { left, right, .. } => {
                self.expr(left);
                self.expr(right);
            }
            HirExpr::Identifier(name, ty, _) => {
                self.effect.reads |= !self.locals.contains_key(name)
                    && self.program.holds_memory(ty)
                    && self.program.globals.iter().any(|g| g.name == *name);
            }
            _ => {}
        }
    }
}
