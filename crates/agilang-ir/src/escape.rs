//! Which functions may store memory of their own scope where code outside
//! them finds it (AGMEM-001/002/003).
//!
//! Memory that a value may lead to is described by markers:
//!
//! | Marker | The memory |
//! | --- | --- |
//! | `OWN` | made in this function's scope (or handed to it by a callee that keeps) |
//! | `0, 1, ...` | that came with that argument (the caller's) |
//! | `GLOBAL` | reachable from variables outside functions |
//! | `SLOT + k` | (in a `try` body or closure) of the variable boxed in slot k |
//!
//! A function's effect records each store as a pair: behind what (a
//! parameter, a global, a slot) and from what (its own memory, a parameter,
//! a global, a slot). A function keeps its memory (is not released when it
//! returns) only when its own memory may end up outside it. At a call, a
//! store of an argument behind another one counts only if that argument
//! really leads to memory; a store behind an argument that is the caller's
//! own memory links the two inside the caller and escapes nothing.
//!
//! Numbers lead nowhere, except whole numbers of 8 bytes (they may be an
//! address or a task's number). Builtins other than those named here are
//! taken to make their results from their arguments and from new memory.
//! Values of functions (closures called through `@call`) are not known, so
//! calling one is taken to store everything everywhere, as before.

use crate::*;
use std::collections::{BTreeSet, HashMap};

type Places = BTreeSet<usize>;
const GLOBAL: usize = usize::MAX;
const OWN: usize = usize::MAX - 1;
/// Memory of a region (region_errors): made between region_begin and
/// region_switch, released by region_free.
const REGION: usize = usize::MAX - 2;
const SLOT: usize = usize::MAX / 2;
/// The variable of environment slot k itself (a store of a new value into
/// it, `box[0] = v`), as opposed to memory its value leads to.
const BOX: usize = SLOT + usize::MAX / 4;
/// The environment parameter of closures and `try` bodies.
const ENVIRONMENT: &str = "agi_env";

#[derive(Default, Clone, PartialEq)]
struct Effect {
    /// (behind, from) pairs; `behind` is never OWN.
    stores: BTreeSet<(usize, usize)>,
    /// It starts a task (which may use the scope's memory later).
    starts: bool,
    /// Markers of what it returns.
    returns: Places,
    /// What may have been stored into memory this function made (own
    /// memory is one place for this): what reading through a pointer to it
    /// gives.
    own: Places,
    /// The same for whole numbers stored into such memory.
    own_ints: Places,
}

impl Effect {
    fn keeps(&self) -> bool {
        self.starts || self.stores.iter().any(|(_, from)| *from == OWN)
    }
}

/// A variable: the memory its value is or points into (where a store through
/// it goes), and the memory that was stored into that memory.
#[derive(Default, Clone, PartialEq)]
struct Local {
    from: Places,
    contents: Places,
    /// What it leads to through text only: text is never changed, so
    /// nothing is stored behind it.
    texts: Places,
    /// What whole numbers stored into what it points to may lead to (kept
    /// apart: nothing is written through the memory they lead to by way of
    /// this variable, and a whole number read through it is one of them).
    ints: Places,
}

impl Local {
    fn all(&self) -> Places {
        let mut out = self.from.clone();
        out.extend(self.contents.iter().copied());
        out.extend(self.texts.iter().copied());
        out.extend(self.ints.iter().copied());
        out
    }
}

/// Builtins whose whole-number results are tasks, coroutines or channels
/// (and what passes through them), which stand for memory.
fn handle_builtin(name: &str) -> bool {
    name.starts_with("task_") || name.starts_with("co_") || name.starts_with("chan_")
}

/// Builtins whose whole-number results may be the address of memory that
/// came in through their arguments (or a handle standing for memory).
fn address_builtin(name: &str) -> bool {
    handle_builtin(name)
        || name.starts_with('@')
        || name.starts_with("hw_")
        || name.starts_with("mem_")
        || name.starts_with("ffi_")
        || name.contains("addr")
        || name.contains("ptr")
}

/// The struct a value is, or points to.
fn struct_of(ty: &Type) -> Option<&str> {
    match ty {
        Type::Struct(name) => Some(name),
        Type::Pointer(inner) => match inner.as_ref() {
            Type::Struct(name) => Some(name),
            _ => None,
        },
        _ => None,
    }
}

fn integer(ty: &Type) -> bool {
    matches!(ty, Type::I64 | Type::U64 | Type::UIntPtr | Type::Unknown)
}

fn leads_nowhere(program: &HirProgram, ty: &Type) -> bool {
    !program.holds_memory(ty)
        && !matches!(ty, Type::I64 | Type::U64 | Type::UIntPtr | Type::Unknown)
}

pub(crate) fn keeping(program: &HirProgram) -> HashSet<String> {
    let (all, fields, _) = analyse(program);
    if std::env::var_os("AGI_ESCAPE_FIELDS").is_some() {
        let mut names: Vec<_> = fields.iter().filter(|(_, p)| !p.is_empty()).collect();
        names.sort();
        for ((st, f), p) in names {
            eprintln!("field {st}.{f} {p:?}");
        }
    }
    if std::env::var_os("AGI_ESCAPE").is_some() {
        let every = std::env::var_os("AGI_ESCAPE_ALL").is_some();
        let mut names: Vec<_> = all
            .iter()
            .filter(|(_, e)| e.keeps() || (every && !e.stores.is_empty()))
            .collect();
        names.sort_by_key(|(n, _)| n.to_string());
        let show = |p: &usize| match *p {
            GLOBAL => "G".to_string(),
            OWN => "own".to_string(),
            p if (BOX..OWN).contains(&p) => format!("v{}", p - BOX),
            p if p >= SLOT => format!("s{}", p - SLOT),
            p => p.to_string(),
        };
        for (name, e) in names {
            let pairs: Vec<String> = e
                .stores
                .iter()
                .map(|(b, f)| format!("{}<-{}", show(b), show(f)))
                .collect();
            eprintln!(
                "keep {name} {} {}",
                pairs.join(","),
                if e.starts { "starts" } else { "" }
            );
        }
    }
    all.into_iter()
        .filter(|(_, e)| e.keeps())
        .map(|(name, _)| name.to_string())
        .collect()
}

/// Functions that store nothing where it outlives the call (no new memory
/// and none of their arguments into their arguments or globals), start no tasks and return nothing found
/// through globals: a loop turn that calls one with its own variables can
/// still give back the turn's memory. Its result must be new memory (or
/// hold none).
pub(crate) fn quiet(program: &HirProgram) -> HashSet<String> {
    effects(program)
        .into_iter()
        // Storing memory of globals anywhere cannot make turn memory last.
        .filter(|(_, e)| e.stores.iter().all(|(_, from)| *from == GLOBAL) && !e.starts)
        // What it returns is new: a result that leads into an argument
        // would let the turn grow or keep memory in that argument.
        .filter(|(_, e)| e.returns.iter().all(|p| *p == OWN))
        .map(|(name, _)| name.to_string())
        .collect()
}

/// Bodies of `try` (agi_inner functions) that only give new values to the
/// variables of the function with the `try`, or store memory of globals:
/// like quiet functions, but the variables are written back by code that
/// the loop-turn check sees.
pub(crate) fn quiet_try(program: &HirProgram) -> HashSet<String> {
    effects(program)
        .into_iter()
        .filter(|(name, _)| name.starts_with("agi_inner_"))
        .filter(|(_, e)| !e.starts)
        .filter(|(_, e)| {
            e.stores
                .iter()
                .all(|(behind, from)| (BOX..OWN).contains(behind) || *from == GLOBAL)
        })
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
            effect.starts
                || effect
                    .stores
                    .iter()
                    .any(|(behind, from)| *behind >= ty.params.len() || *from == OWN)
        })
}

fn is_value(name: &str) -> bool {
    name.starts_with("agi_inner_") || name.starts_with("agi_value_")
}

/// Whether the function releases a region of memory itself, with
/// `region_free` as a statement of its own body (not inside a branch).
fn calls_region_free(body: &[HirStmt]) -> bool {
    body.iter().any(|stmt| {
        matches!(stmt, HirStmt::Expr(HirExpr::Call { callee, .. }) if callee_name(callee) == "region_free")
    })
}

fn visit_expr<'a>(e: &'a HirExpr, f: &mut dyn FnMut(&'a HirExpr)) {
    f(e);
    match e {
        HirExpr::ListLiteral(items, ..) => items.iter().for_each(|x| visit_expr(x, f)),
        HirExpr::ObjectLiteral(items, ..) => items.iter().for_each(|(_, x)| visit_expr(x, f)),
        HirExpr::MemberAccess { object, .. } => visit_expr(object, f),
        HirExpr::Index { object, index, .. } => {
            visit_expr(object, f);
            visit_expr(index, f);
        }
        HirExpr::Call { callee, args, .. } => {
            visit_expr(callee, f);
            args.iter().for_each(|x| visit_expr(x, f));
        }
        HirExpr::Binary { left, right, .. } => {
            visit_expr(left, f);
            visit_expr(right, f);
        }
        _ => {}
    }
}

fn visit_body<'a>(
    body: &'a [HirStmt],
    f: &mut dyn FnMut(&'a HirExpr),
    assigned: &mut dyn FnMut(&'a HirExpr),
) {
    for stmt in body {
        match stmt {
            HirStmt::Let { value, .. } | HirStmt::Expr(value) => visit_expr(value, f),
            HirStmt::Assign { target, value, .. } => {
                assigned(target);
                visit_expr(target, f);
                visit_expr(value, f);
            }
            HirStmt::Return { value, .. } => {
                if let Some(v) = value {
                    visit_expr(v, f);
                }
            }
            HirStmt::If {
                condition,
                then_body,
                else_body,
                ..
            } => {
                visit_expr(condition, f);
                visit_body(then_body, f, assigned);
                visit_body(else_body, f, assigned);
            }
            HirStmt::Match { subject, arms, .. } => {
                visit_expr(subject, f);
                arms.iter().for_each(|a| visit_body(&a.body, f, assigned));
            }
            HirStmt::While {
                condition, body, ..
            } => {
                visit_expr(condition, f);
                visit_body(body, f, assigned);
            }
            HirStmt::ForIn { iterable, body, .. } => {
                visit_expr(iterable, f);
                visit_body(body, f, assigned);
            }
            HirStmt::Break { .. } | HirStmt::Continue { .. } => {}
        }
    }
}

/// Functions used as values (passed, stored, started as tasks): their
/// callers are not all known.
fn valued_functions(program: &HirProgram) -> HashSet<String> {
    let functions: HashSet<&str> = program.functions.iter().map(|f| f.name.as_str()).collect();
    let mut callees: HashMap<*const HirExpr, ()> = HashMap::new();
    let mut named: Vec<(*const HirExpr, String)> = Vec::new();
    for function in &program.functions {
        visit_body(
            &function.body,
            &mut |e| match e {
                HirExpr::Call { callee, .. } => {
                    callees.insert(callee.as_ref() as *const HirExpr, ());
                }
                HirExpr::Identifier(name, ..) if functions.contains(name.as_str()) => {
                    named.push((e as *const HirExpr, name.clone()));
                }
                _ => {}
            },
            &mut |_| {},
        );
    }
    for g in &program.globals {
        visit_expr(&g.value, &mut |e| {
            if let HirExpr::Identifier(name, ..) = e {
                if functions.contains(name.as_str()) {
                    named.push((std::ptr::null(), name.clone()));
                }
            }
        });
    }
    named
        .into_iter()
        .filter(|(at, _)| !callees.contains_key(at))
        .map(|(_, name)| name)
        .collect()
}

/// Globals that are plain numbers: of a number type, set to a number
/// literal and never assigned or given by address. (Other whole-number
/// globals may hold addresses or handles.)
fn number_globals(program: &HirProgram) -> HashSet<&str> {
    let mut changed: HashSet<&str> = HashSet::new();
    for function in &program.functions {
        let mut roots: Vec<&str> = Vec::new();
        let mut addressed: Vec<&str> = Vec::new();
        visit_body(
            &function.body,
            &mut |e| {
                if let HirExpr::Call { callee, args, .. } = e {
                    if callee_name(callee) == "@address" {
                        if let Some((name, _)) = args.first().and_then(root) {
                            addressed.push(name);
                        }
                    }
                }
            },
            &mut |target| {
                if let Some((name, _)) = root(target) {
                    roots.push(name);
                }
            },
        );
        changed.extend(roots);
        changed.extend(addressed);
    }
    program
        .globals
        .iter()
        .filter(|g| {
            matches!(
                g.value,
                HirExpr::Integer(..) | HirExpr::Float(..) | HirExpr::Bool(..)
            )
        })
        .filter(|g| g.ty.is_numeric() || g.ty == Type::Bool)
        .filter(|g| !changed.contains(g.name.as_str()))
        .map(|g| g.name.as_str())
        .collect()
}

fn effects(program: &HirProgram) -> HashMap<&str, Effect> {
    analyse(program).0
}

type Fields = HashMap<(String, String), Places>;

/// The effects of all functions, what whole-number fields hold, and whether
/// function values store into globals.
fn analyse(program: &HirProgram) -> (HashMap<&str, Effect>, Fields, bool) {
    let mut effects: HashMap<&str, Effect> = HashMap::new();
    let functions: HashSet<&str> = program.functions.iter().map(|f| f.name.as_str()).collect();
    let numbers = number_globals(program);
    let globals: HashSet<&str> = program.globals.iter().map(|g| g.name.as_str()).collect();
    // Nobody knows which function a value holds.
    let mut values_store_globally = false;
    let mut fields: HashMap<(String, String), Places> = HashMap::new();
    let valued = valued_functions(program);
    loop {
        let mut changed = false;
        for function in &program.functions {
            let mut finder = Finder {
                fields: &fields,
                new_fields: HashMap::new(),
                name: function.name.clone(),
                params: function.params.len(),
                valued: &valued,
                program,
                functions: &functions,
                globals: &globals,
                numbers: &numbers,
                effects: &effects,
                values_store_globally,
                locals: HashMap::new(),
                externs: program.externs.iter().map(|e| e.name.clone()).collect(),
                effect: Effect::default(),
                own_boxes: BTreeSet::new(),
                trace: std::env::var("AGI_ESCAPE_FN").is_ok_and(|n| n == function.name),
            };
            finder.seed(function);
            loop {
                let before = (finder.locals.clone(), finder.effect.clone());
                finder.block(&function.body);
                if before == (finder.locals.clone(), finder.effect.clone()) {
                    break;
                }
            }
            let new_fields = std::mem::take(&mut finder.new_fields);
            let mut effect = finder.effect;
            if calls_region_free(&function.body) {
                // A region function (see region_free): what it makes
                // while running is released before it returns, and it
                // hands back only memory made after region_switch. By its
                // contract it stores neither that memory nor its arguments
                // anywhere that outlives the call.
                // What it returns is as found (a number stays a number).
                let returns = std::mem::take(&mut effect.returns);
                effect = Effect {
                    stores: BTreeSet::new(),
                    starts: false,
                    returns,
                    own: Places::new(),
                    own_ints: Places::new(),
                };
            }
            for (key, places) in new_fields {
                let known = fields.entry(key).or_default();
                let before = known.len();
                known.extend(places);
                if known.len() != before {
                    changed = true;
                }
            }
            if is_value(&function.name)
                && effect.stores.iter().any(|(b, _)| *b == GLOBAL)
                && !values_store_globally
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
    (effects, fields, values_store_globally)
}

struct Finder<'a> {
    program: &'a HirProgram,
    functions: &'a HashSet<&'a str>,
    globals: &'a HashSet<&'a str>,
    /// Globals that are plain numbers (number_globals).
    numbers: &'a HashSet<&'a str>,
    /// What whole numbers stored in each field of a struct may lead to, in
    /// any function: OWN (memory of some function), GLOBAL, or nothing
    /// when only plain numbers are stored there.
    fields: &'a HashMap<(String, String), Places>,
    new_fields: HashMap<(String, String), Places>,
    /// The function, and how many parameters it has.
    name: String,
    params: usize,
    valued: &'a HashSet<String>,
    effects: &'a HashMap<&'a str, Effect>,
    values_store_globally: bool,
    /// What each variable may lead to.
    locals: HashMap<String, Local>,
    /// Functions of other languages.
    externs: HashSet<String>,
    effect: Effect,
    /// Boxes this function made for its own variables (`@box`): `b[0]` is
    /// the variable itself, not memory behind a pointer.
    own_boxes: BTreeSet<String>,
    trace: bool,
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
    /// Parameters lead to the memory of the arguments (text apart).
    fn seed(&mut self, function: &HirFunction) {
        for (i, param) in function.params.iter().enumerate() {
            let from = if leads_nowhere(self.program, &param.ty) {
                Places::new()
            } else {
                [i].into()
            };
            let local = if param.ty == Type::String {
                Local {
                    texts: from,
                    ..Local::default()
                }
            } else {
                Local {
                    from,
                    ..Local::default()
                }
            };
            self.locals.insert(param.name.clone(), local);
        }
    }

    /// `root`, where `b[0]` of an own box is the boxed variable itself.
    fn root<'e>(&self, place: &'e HirExpr) -> Option<(&'e str, bool)> {
        match place {
            HirExpr::Index { object, index, .. }
                if matches!(index.as_ref(), HirExpr::Integer(0, ..))
                    && matches!(object.as_ref(), HirExpr::Identifier(b, ..) if self.own_boxes.contains(b)) =>
            {
                match object.as_ref() {
                    HirExpr::Identifier(b, ..) => Some((b, false)),
                    _ => None,
                }
            }
            HirExpr::MemberAccess { object, .. } => self.root(object),
            HirExpr::Index { object, .. } => {
                let (name, followed) = self.root(object)?;
                Some((name, followed || matches!(object.ty(), Type::Pointer(_))))
            }
            _ => root(place),
        }
    }

    /// The markers of the memory a value may lead to.
    fn markers(&self, expr: &HirExpr) -> Places {
        let ty = expr.ty();
        if leads_nowhere(self.program, ty) && !matches!(expr, HirExpr::Call { .. }) {
            return Places::new();
        }
        match expr {
            HirExpr::Integer(..)
            | HirExpr::Float(..)
            | HirExpr::Bool(..)
            | HirExpr::String(..)
            | HirExpr::EnumVariant { .. } => Places::new(),
            HirExpr::Identifier(name, ..) => match self.locals.get(name) {
                Some(local) => local.all(),
                None if self.numbers.contains(name.as_str()) => Places::new(),
                None if self.globals.contains(name.as_str()) => [GLOBAL].into(),
                // A name bound where this does not look (a pattern, say):
                // it may hold memory of the scope.
                None => [OWN].into(),
            },
            HirExpr::MemberAccess {
                object, member, ty, ..
            } if integer(ty) && *ty != Type::Unknown => match struct_of(object.ty()) {
                Some(name) => self
                    .fields
                    .get(&(name.to_string(), member.clone()))
                    .cloned()
                    .unwrap_or_default(),
                None => self.markers(object),
            },
            // A whole number read out of memory: the whole numbers stored
            // there.
            HirExpr::MemberAccess { object, .. } | HirExpr::Index { object, .. } => {
                match object.as_ref() {
                    HirExpr::Identifier(name, Type::Pointer(_), _)
                        if self.locals.contains_key(name) =>
                    {
                        self.read_through(name)
                    }
                    _ => self.markers(object),
                }
            }
            HirExpr::Binary {
                left,
                right,
                op,
                ty,
                ..
            } => {
                if *op == HirBinaryOp::Add && *left.ty() == Type::String {
                    // A new text: the parts are copied.
                    return [OWN].into();
                }
                // Comparisons, truth values and other results that hold no
                // memory.
                if leads_nowhere(self.program, ty) {
                    return Places::new();
                }
                // The distance between two addresses or pointers is a plain
                // number.
                if *op == HirBinaryOp::Subtract
                    && matches!(left.ty(), Type::UIntPtr | Type::Pointer(_))
                    && matches!(right.ty(), Type::UIntPtr | Type::Pointer(_))
                {
                    return Places::new();
                }
                // A pointer moved by a number points into the same memory.
                if matches!(op, HirBinaryOp::Add | HirBinaryOp::Subtract) {
                    if matches!(left.ty(), Type::Pointer(_)) && integer(right.ty()) {
                        return self.markers(left);
                    }
                    if matches!(right.ty(), Type::Pointer(_))
                        && integer(left.ty())
                        && *op == HirBinaryOp::Add
                    {
                        return self.markers(right);
                    }
                }
                let mut out = self.markers(left);
                out.extend(self.markers(right));
                out
            }
            HirExpr::ListLiteral(items, _, _) => {
                let mut out: Places = [OWN].into();
                items.iter().for_each(|e| out.extend(self.markers(e)));
                out
            }
            HirExpr::ObjectLiteral(items, ty, _) => {
                // A struct is a value; anything else becomes JSON (new).
                let mut out = Places::new();
                if !matches!(ty, Type::Struct(_)) {
                    out.insert(OWN);
                }
                items.iter().for_each(|(_, e)| out.extend(self.markers(e)));
                out
            }
            HirExpr::Call {
                callee, args, ty, ..
            } => {
                let name = callee_name(callee);
                let memory = !leads_nowhere(self.program, ty);
                match name {
                    "mem_alloc" | "mem_resize" | "@zero" | "@size" | "@function" => Places::new(),
                    "@own" => [OWN].into(),
                    // The address of a variable of this function is its own
                    // memory; of a place behind a pointer, that memory.
                    "@address" => match self.root(&args[0]) {
                        Some((name, false)) if self.locals.contains_key(name) => [OWN].into(),
                        Some((name, true)) if self.locals.contains_key(name) => {
                            let mut out = self.locals[name].all();
                            out.insert(OWN);
                            out
                        }
                        _ => {
                            let mut out: Places = [OWN].into();
                            out.extend(self.markers(&args[0]));
                            out
                        }
                    },
                    // An address and a pointer of the same memory: what the
                    // variable points into (not what was stored there).
                    "@ptr" => match &args[0] {
                        HirExpr::Identifier(n, ..)
                            if self.locals.contains_key(n) && !self.own_boxes.contains(n) =>
                        {
                            let local = &self.locals[n];
                            let mut out = local.from.clone();
                            out.extend(local.texts.iter().copied());
                            out
                        }
                        other => self.markers(other),
                    },
                    "@if" => {
                        let mut out = self.markers(&args[1]);
                        out.extend(self.markers(&args[2]));
                        out
                    }
                    "@box" => {
                        let mut out: Places = [OWN].into();
                        out.extend(self.markers(&args[0]));
                        out
                    }
                    name if !memory && !handle_builtin(name) => Places::new(),
                    // New text from a builtin: text leads to no other memory.
                    name if *ty == Type::String
                        && !name.starts_with('@')
                        && !self.functions.contains(name)
                        && !self.externs.contains(name) =>
                    {
                        [OWN].into()
                    }
                    // A number from a builtin that reads memory is a plain
                    // number unless the builtin makes addresses. Functions
                    // of other languages are not builtins and stay unknown.
                    name if integer(ty)
                        && *ty != Type::Unknown
                        && !address_builtin(name)
                        && !self.functions.contains(name)
                        && !self.externs.contains(name) =>
                    {
                        args.iter().for_each(|a| {
                            self.markers(a);
                        });
                        Places::new()
                    }
                    name if self.functions.contains(name) => {
                        let Some(effect) = self.effects.get(name) else {
                            // Not analysed yet: nothing so far.
                            return Places::new();
                        };
                        let mut out = Places::new();
                        for marker in &effect.returns {
                            match *marker {
                                OWN => {
                                    out.insert(OWN);
                                }
                                GLOBAL => {
                                    out.insert(GLOBAL);
                                }
                                i if i < SLOT => {
                                    if let Some(arg) = args.get(i) {
                                        out.extend(self.markers(arg));
                                    }
                                }
                                _ => {
                                    out.insert(OWN);
                                }
                            }
                        }
                        out
                    }
                    _ => {
                        // A builtin: new memory, or what its arguments lead to.
                        let mut out: Places = [OWN].into();
                        for arg in args {
                            if name.starts_with('@') || !leads_nowhere(self.program, arg.ty()) {
                                out.extend(self.markers(arg));
                            }
                        }
                        out
                    }
                }
            }
        }
    }

    fn add_to(&mut self, name: &str, from: Places) {
        self.locals
            .entry(name.to_string())
            .or_default()
            .from
            .extend(from);
    }

    /// How a value of this type is kept with what it is stored into (see
    /// store_typed).
    fn kind(&self, ty: &Type) -> u8 {
        if integer(ty) && *ty != Type::Unknown {
            2
        } else if self.inert(ty, 0) {
            1
        } else {
            0
        }
    }

    /// Whether nothing can be written through a value of this type: text,
    /// numbers, truth values, and structs of only such fields (whole numbers
    /// in them, by `fields`, only ever plain numbers). Memory such values
    /// lead to is kept with texts.
    fn inert(&self, ty: &Type, depth: usize) -> bool {
        match ty {
            Type::String | Type::Bool | Type::Enum(_) | Type::F32 | Type::F64 => true,
            Type::Struct(name) if depth < 4 => {
                match self.program.structs.iter().find(|s| s.name == *name) {
                    Some(s) => s.fields.iter().all(|f| {
                        if integer(&f.ty) {
                            f.ty != Type::Unknown
                                && self
                                    .fields
                                    .get(&(name.clone(), f.name.clone()))
                                    .map_or(true, |p| p.is_empty())
                        } else {
                            self.inert(&f.ty, depth + 1)
                        }
                    }),
                    None => false,
                }
            }
            other => other.is_numeric() && !integer(other),
        }
    }

    /// A value of this type now in the variable.
    fn add_value(&mut self, name: &str, from: Places, ty: &Type) {
        let boxed = self.own_boxes.contains(name);
        let inert = *ty == Type::String || (matches!(ty, Type::Struct(_)) && self.inert(ty, 0));
        let local = self.locals.entry(name.to_string()).or_default();
        if boxed {
            // A new value for the variable in the box.
            local.contents.extend(from);
        } else if inert {
            local.texts.extend(from);
        } else {
            local.from.extend(from);
        }
    }

    /// Where a store through this value may go. Text holds no memory of
    /// its own to store into.
    fn behind(&self, e: &HirExpr) -> Places {
        if *e.ty() == Type::String {
            return Places::new();
        }
        if let HirExpr::Identifier(name, ..) = e {
            if let Some(local) = self.locals.get(name) {
                let mut out = local.from.clone();
                out.extend(local.contents.iter().copied());
                return out;
            }
        }
        self.markers(e)
    }

    /// Memory `from` is now behind `behind` (markers): stores for the parts
    /// outside this function, links for its own.
    fn store(&mut self, behind: &Places, from: &Places, local: Option<&str>) {
        self.store_typed(behind, from, local, 0);
    }

    /// kind: 0 memory, 1 text (or values nothing is written through), 2 a
    /// whole number.
    fn store_typed(&mut self, behind: &Places, from: &Places, local: Option<&str>, kind: u8) {
        for b in behind {
            if *b == OWN || *b == REGION {
                if kind == 2 {
                    self.effect.own_ints.extend(from.iter().copied());
                } else {
                    self.effect.own.extend(from.iter().copied());
                }
                continue;
            }
            for f in from {
                if self.trace && !self.effect.stores.contains(&(*b, *f)) {
                    eprintln!("  store {b} <- {f}");
                }
                self.effect.stores.insert((*b, *f));
            }
        }
        if let Some(name) = local {
            if let Some(l) = self.locals.get_mut(name) {
                match kind {
                    1 => l.texts.extend(from.iter().copied()),
                    2 => l.ints.extend(from.iter().copied()),
                    _ => l.contents.extend(from.iter().copied()),
                }
            }
        }
    }

    /// A whole number stored in a field of a struct (see `fields`).
    /// What a value read through the pointer in the variable may lead to:
    /// what was stored into what it points to, memory of arguments and
    /// globals it points into (whose contents are not known here), and for
    /// memory this function made, whatever was stored into such memory.
    fn read_through(&self, name: &str) -> Places {
        let local = &self.locals[name];
        if self.own_boxes.contains(name) {
            let mut out = local.contents.clone();
            out.extend(local.texts.iter().copied());
            out.extend(local.ints.iter().copied());
            return out;
        }
        let mut out = local.contents.clone();
        out.extend(local.texts.iter().copied());
        out.extend(local.ints.iter().copied());
        for m in &local.from {
            if *m == OWN || *m == REGION {
                out.extend(self.effect.own.iter().copied());
                out.extend(self.effect.own_ints.iter().copied());
            } else {
                out.insert(*m);
            }
        }
        out
    }

    /// Markers as they mean anything in any function: GLOBAL, OWN (memory
    /// of some function), and for a parameter what the callers pass for it
    /// (recorded as the field "#i" of the function).
    fn normal(&self, from: &Places) -> Places {
        let mut out = Places::new();
        for m in from {
            match *m {
                GLOBAL => {
                    out.insert(GLOBAL);
                }
                i if i < SLOT
                    && i < self.params
                    && !self.valued.contains(&self.name)
                    && self.name != "main" =>
                {
                    if let Some(given) = self.fields.get(&(self.name.clone(), format!("#{i}"))) {
                        out.extend(given.iter().copied());
                    }
                }
                _ => {
                    out.insert(OWN);
                }
            }
        }
        out
    }

    fn field_store(&mut self, structure: &str, field: &str, from: &Places) {
        let normal = self.normal(from);
        if normal.is_empty() {
            return;
        }
        let key = (structure.to_string(), field.to_string());
        if std::env::var("AGI_ESCAPE_FIELD").is_ok_and(|f| f == format!("{structure}.{field}")) {
            eprintln!(
                "field {structure}.{field} gets {normal:?} (from {from:?}) in {}",
                self.name
            );
        }
        if self.fields.get(&key).is_some_and(|k| normal.is_subset(k)) {
            return;
        }
        self.new_fields.entry(key).or_default().extend(normal);
    }

    fn assign(&mut self, target: &HirExpr, value: &HirExpr) {
        if let HirExpr::MemberAccess {
            object, member, ty, ..
        } = target
        {
            if integer(ty) && *ty != Type::Unknown {
                if let Some(name) = struct_of(object.ty()) {
                    let from = self.markers(value);
                    self.field_store(name, member, &from);
                    return;
                }
            }
        }
        let from = self.markers(value);
        if from.is_empty() {
            return;
        }
        // A new value for a variable of the function that made the `try`
        // (its box, from the environment).
        if let HirExpr::Index { object, index, .. } = target {
            if let (HirExpr::Identifier(b, ..), HirExpr::Integer(0, ..)) =
                (object.as_ref(), index.as_ref())
            {
                if let Some(local) = self.locals.get(b) {
                    if local.from.len() == 1 && local.contents.is_empty() && local.texts.is_empty()
                    {
                        if let Some(&m) = local.from.iter().next() {
                            if (SLOT..BOX).contains(&m) {
                                let boxed: Places = [m - SLOT + BOX].into();
                                self.store(&boxed, &from, None);
                                return;
                            }
                        }
                    }
                }
            }
        }
        match self.root(target) {
            Some((name, followed)) => {
                let name = name.to_string();
                if !self.locals.contains_key(&name) {
                    // A global variable, or something behind it.
                    self.store(&[GLOBAL].into(), &from, None);
                    return;
                }
                let kind = self.kind(value.ty());
                if followed {
                    // Stores through a pointer go where it points.
                    let behind = self.locals[&name].from.clone();
                    self.store_typed(&behind, &from, Some(&name), kind);
                } else {
                    self.add_value(&name, from, value.ty());
                }
            }
            None => {
                let behind = self.behind(target);
                self.store(&behind, &from, None);
            }
        }
    }

    fn block(&mut self, body: &[HirStmt]) {
        for stmt in body {
            let before = self.trace.then(|| self.effect.stores.clone());
            self.statement(stmt);
            if let Some(before) = before {
                if before != self.effect.stores {
                    let text = format!("{stmt:?}");
                    eprintln!("  by {}", &text[..text.len().min(4000)]);
                }
            }
        }
    }

    fn statement(&mut self, stmt: &HirStmt) {
        match stmt {
            HirStmt::Let {
                name, ty, value, ..
            } => {
                self.expr(value);
                // A box taken from the environment: the variable of slot k.
                if let HirExpr::Index { object, index, .. } = value {
                    if let (HirExpr::Identifier(env, ..), HirExpr::Integer(k, ..)) =
                        (object.as_ref(), index.as_ref())
                    {
                        if env == ENVIRONMENT && *k >= 0 {
                            self.add_to(name, [SLOT + *k as usize].into());
                            return;
                        }
                    }
                }
                if let HirExpr::Call { callee, args, .. } = value {
                    if callee_name(callee) == "@box" {
                        // The box is own memory; what it holds is its
                        // contents.
                        self.own_boxes.insert(name.clone());
                        let held = args.first().map(|a| self.markers(a)).unwrap_or_default();
                        let local = self.locals.entry(name.clone()).or_default();
                        local.from.insert(OWN);
                        local.contents.extend(held);
                        return;
                    }
                }
                let from = self.markers(value);
                if self.trace {
                    let text = format!("{value:?}");
                    eprintln!(
                        "  let {name} = {from:?} from {}",
                        &text[..text.len().min(400)]
                    );
                }
                let ty = if *ty == Type::Unknown { value.ty() } else { ty };
                self.add_value(name, from, ty);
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
                    let markers = self.markers(value);
                    self.effect.returns.extend(markers);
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
                let from = self.markers(iterable);
                for name in [Some(key_name), value_name.as_ref()].into_iter().flatten() {
                    self.add_to(name, from.clone());
                }
                self.block(body);
            }
            HirStmt::Break { .. } | HirStmt::Continue { .. } => {}
        }
    }

    /// Everything the arguments lead to may now be behind everything else
    /// (what is not known about a call).
    fn mix(&mut self, args: &[HirExpr]) {
        let mut all: Places = [OWN].into();
        args.iter().for_each(|a| all.extend(self.markers(a)));
        for arg in args {
            let behind = self.markers(arg);
            let local = self.root(arg).map(|(n, _)| n.to_string());
            self.store(&behind, &all, local.as_deref());
        }
        if self.values_store_globally {
            self.store(&[GLOBAL].into(), &all, None);
        }
    }

    /// The effect of a `try` body or closure `f` whose environment holds the
    /// boxes in `parts` (parts[0] is f). Gives false when f is not known.
    fn closure_effect(&mut self, parts: &[HirExpr]) -> bool {
        let Some(HirExpr::Identifier(function, ..)) = parts.first() else {
            return false;
        };
        if !self.functions.contains(function.as_str()) {
            return false;
        }
        let Some(effect) = self.effects.get(function.as_str()).cloned() else {
            // Not analysed yet: nothing known so far (the fixed point adds it).
            return true;
        };
        self.effect.starts |= effect.starts;
        let mut all: Places = [OWN].into();
        parts[1..].iter().for_each(|p| all.extend(self.markers(p)));
        let slot = |this: &Self, marker: usize| -> (Places, Option<String>, bool) {
            match marker {
                OWN => ([OWN].into(), None, false),
                GLOBAL => ([GLOBAL].into(), None, false),
                // The variable itself: an own box takes the value; any other
                // box is what its value leads to.
                m if (BOX..OWN).contains(&m) => match parts.get(m - BOX) {
                    Some(HirExpr::Identifier(b, ..)) if this.own_boxes.contains(b) => {
                        (Places::new(), Some(b.clone()), true)
                    }
                    Some(part) => (this.markers(part), None, false),
                    None => (all.clone(), None, false),
                },
                m if m >= SLOT => match parts.get(m - SLOT) {
                    Some(HirExpr::Identifier(b, ..)) if this.own_boxes.contains(b) => {
                        (this.markers(&parts[m - SLOT]), Some(b.clone()), true)
                    }
                    Some(part) => (this.markers(part), None, false),
                    None => (all.clone(), None, false),
                },
                _ => (all.clone(), None, false),
            }
        };
        for (behind, from) in &effect.stores {
            let (mut from_markers, own_from, _) = slot(self, *from);
            // A value taken from an own box is what the box holds.
            if let Some(b) = own_from {
                if *from >= SLOT && *from < BOX {
                    from_markers = self.read_through(&b);
                }
            }
            let (behind_markers, own_box, is_own) = slot(self, *behind);
            if is_own {
                // Into this function's own variable.
                if let Some(b) = own_box {
                    self.add_value(&b, from_markers.clone(), &Type::Unknown);
                }
                let outside: Places = behind_markers.into_iter().filter(|m| *m != OWN).collect();
                self.store(&outside, &from_markers, None);
            } else {
                self.store(&behind_markers, &from_markers, None);
            }
        }
        true
    }

    fn expr(&mut self, expr: &HirExpr) {
        match expr {
            HirExpr::Call { callee, args, .. } => {
                let name = callee_name(callee);
                // `@try(@closure(body, boxes...))`: the body's own effect,
                // not that of an unknown function value.
                if name == "@try" {
                    if let Some(HirExpr::Call {
                        callee: inner,
                        args: parts,
                        ..
                    }) = args.first()
                    {
                        if callee_name(inner) == "@closure" && !parts.is_empty() {
                            parts.iter().for_each(|e| self.expr(e));
                            let parts = parts.clone();
                            if self.closure_effect(&parts) {
                                return;
                            }
                        }
                    }
                }
                args.iter().for_each(|e| self.expr(e));
                match name {
                    "@call" | "@try" | "co_resume" | "co_part" | "@closure" => {
                        self.mix(args);
                        if name.starts_with("co_") {
                            // A coroutine's memory joins the scope that
                            // resumes it, and it may hold memory of anyone
                            // (a handle is a number, which leads nowhere it
                            // can be followed): keep it all.
                            let all: Places = [OWN].into();
                            self.store(&[GLOBAL].into(), &all, None);
                        }
                        return;
                    }
                    "co_new" => {
                        self.effect.starts = true;
                        return;
                    }
                    // Bytes copied from memory to memory: what the source
                    // holds may now be in the target.
                    "mem_copy" | "mem_move" => {
                        if let (Some(target), Some(source)) = (args.first(), args.get(1)) {
                            let from = match source {
                                HirExpr::Identifier(n, Type::Pointer(_), _)
                                    if self.locals.contains_key(n) =>
                                {
                                    self.read_through(n)
                                }
                                _ => self.markers(source),
                            };
                            let behind = self.behind(target);
                            let local = self.root(target).map(|(n, _)| n.to_string());
                            self.store(&behind, &from, local.as_deref());
                        }
                        return;
                    }
                    "append" => {
                        if let (Some(list), Some(value)) = (args.first(), args.get(1)) {
                            let behind = self.behind(list);
                            let from = self.markers(value);
                            let local = self.root(list).map(|(n, _)| n.to_string());
                            self.store(&behind, &from, local.as_deref());
                        }
                        return;
                    }
                    _ => {}
                }
                // What whole numbers the callee's parameters get.
                if self.functions.contains(name) {
                    for (i, arg) in args.iter().enumerate() {
                        if integer(arg.ty()) && *arg.ty() != Type::Unknown {
                            let given = self.markers(arg);
                            let normal = self.normal(&given);
                            self.field_store(name, &format!("#{i}"), &normal);
                        }
                    }
                }
                let Some(effect) = self.effects.get(name).cloned() else {
                    return;
                };
                self.effect.starts |= effect.starts;
                if effect.returns.contains(&OWN) {
                    // Memory it made may hold other memory it made (or its
                    // arguments'): reading through it gives memory.
                    self.effect.own.insert(OWN);
                    for m in &effect.own {
                        if *m < SLOT {
                            if let Some(arg) = args.get(*m) {
                                let more = self.markers(arg);
                                self.effect.own.extend(more);
                            }
                        } else if *m == GLOBAL {
                            self.effect.own.insert(GLOBAL);
                        }
                    }
                    for m in &effect.own_ints {
                        match *m {
                            i if i < SLOT => {
                                if let Some(arg) = args.get(i) {
                                    let more = self.markers(arg);
                                    self.effect.own_ints.extend(more);
                                }
                            }
                            GLOBAL => {
                                self.effect.own_ints.insert(GLOBAL);
                            }
                            _ => {
                                self.effect.own_ints.insert(OWN);
                            }
                        }
                    }
                }
                let marks = |this: &Self, marker: usize| -> Places {
                    match marker {
                        OWN => [OWN].into(),
                        GLOBAL => [GLOBAL].into(),
                        i if i < SLOT => match args.get(i) {
                            Some(arg) if !leads_nowhere(this.program, arg.ty()) => {
                                this.markers(arg)
                            }
                            Some(_) => Places::new(),
                            None => [OWN].into(),
                        },
                        _ => [OWN, GLOBAL].into(),
                    }
                };
                for (behind, from) in &effect.stores {
                    let from_markers = marks(self, *from);
                    if from_markers.is_empty() {
                        continue;
                    }
                    let behind_markers = match args.get(*behind) {
                        Some(arg) if *behind < SLOT && !leads_nowhere(self.program, arg.ty()) => {
                            self.behind(arg)
                        }
                        _ => marks(self, *behind),
                    };
                    let kind = match args.get(*from) {
                        Some(a) if *from < SLOT => self.kind(a.ty()),
                        _ => 0,
                    };
                    // A whole number has no contents of its own: what is
                    // stored through an address it holds is in the memory it
                    // leads to, not in the variable.
                    let local = if *behind < SLOT {
                        args.get(*behind)
                            .filter(|a| !integer(a.ty()))
                            .and_then(|a| self.root(a))
                            .map(|(n, _)| n.to_string())
                    } else {
                        None
                    };
                    self.store_typed(&behind_markers, &from_markers, local.as_deref(), kind);
                }
            }
            HirExpr::ListLiteral(items, _, _) => items.iter().for_each(|e| self.expr(e)),
            HirExpr::ObjectLiteral(items, ty, _) => {
                items.iter().for_each(|(_, e)| self.expr(e));
                if let Type::Struct(name) = ty {
                    for (field, e) in items {
                        if integer(e.ty()) && *e.ty() != Type::Unknown {
                            let from = self.markers(e);
                            self.field_store(name, field, &from);
                        }
                    }
                }
            }
            HirExpr::MemberAccess { object, .. } => self.expr(object),
            HirExpr::Index { object, index, .. } => {
                self.expr(object);
                self.expr(index);
            }
            HirExpr::Binary { left, right, .. } => {
                self.expr(left);
                self.expr(right);
            }
            _ => {}
        }
    }
}

// ---- Region safety (AGMEM-012) ----
//
// A region function releases what it made between `region_begin` and
// `region_switch` with `region_free`. The compiler checks, with the effects
// above, that none of that memory can still be reached afterwards:
// - the three calls are statements of the function's body, in that order,
//   each once, and nothing returns before `region_free`;
// - between begin and switch, nothing new is stored where it outlives the
//   region (the arguments' memory, globals);
// - after the switch, memory of the region is neither stored there nor
//   returned (it may be read, to copy it);
// - after `region_free`, memory of the region is not used.
// Memory is followed as everywhere else in this file (conservatively), so
// code that copies through numbers taken from the region's memory, or calls
// functions of other languages, may be refused: keep such code outside the
// region, or copy with text_copy and new values.

fn top_call(stmt: &HirStmt) -> Option<(&str, &[HirExpr], Option<&str>)> {
    match stmt {
        HirStmt::Let {
            name,
            value: HirExpr::Call { callee, args, .. },
            ..
        } => Some((callee_name(callee), args, Some(name))),
        HirStmt::Expr(HirExpr::Call { callee, args, .. }) => {
            Some((callee_name(callee), args, None))
        }
        _ => None,
    }
}

fn returns_in(body: &[HirStmt]) -> Option<Span> {
    for stmt in body {
        match stmt {
            HirStmt::Return { span, .. } => return Some(*span),
            HirStmt::If {
                then_body,
                else_body,
                ..
            } => {
                if let Some(s) = returns_in(then_body).or_else(|| returns_in(else_body)) {
                    return Some(s);
                }
            }
            HirStmt::While { body, .. } | HirStmt::ForIn { body, .. } => {
                if let Some(s) = returns_in(body) {
                    return Some(s);
                }
            }
            HirStmt::Match { arms, .. } => {
                for arm in arms {
                    if let Some(s) = returns_in(&arm.body) {
                        return Some(s);
                    }
                }
            }
            _ => {}
        }
    }
    None
}

fn stmt_span(stmt: &HirStmt) -> Span {
    match stmt {
        HirStmt::Let { span, .. }
        | HirStmt::Assign { span, .. }
        | HirStmt::Return { span, .. }
        | HirStmt::Break { span }
        | HirStmt::Continue { span }
        | HirStmt::If { span, .. }
        | HirStmt::Match { span, .. }
        | HirStmt::While { span, .. }
        | HirStmt::ForIn { span, .. } => *span,
        HirStmt::Expr(e) => expr_span(e),
    }
}

fn expr_span(e: &HirExpr) -> Span {
    match e {
        HirExpr::Identifier(_, _, s)
        | HirExpr::Integer(_, _, s)
        | HirExpr::Float(_, _, s)
        | HirExpr::String(_, _, s)
        | HirExpr::Bool(_, _, s)
        | HirExpr::ListLiteral(_, _, s)
        | HirExpr::ObjectLiteral(_, _, s) => *s,
        HirExpr::EnumVariant { span, .. }
        | HirExpr::MemberAccess { span, .. }
        | HirExpr::Index { span, .. }
        | HirExpr::Call { span, .. }
        | HirExpr::Binary { span, .. } => *span,
    }
}

fn describe(marker: usize, function: &HirFunction) -> String {
    match marker {
        GLOBAL => "memory of globals (or reached from them)".to_string(),
        i if i < function.params.len() => {
            format!("the memory of the argument `{}`", function.params[i].name)
        }
        _ => "memory outside the function".to_string(),
    }
}

/// Errors of region functions: what the rules above refuse, with where.
pub(crate) fn region_errors(program: &HirProgram) -> Vec<(String, Span)> {
    let mut errors = Vec::new();
    if !program.functions.iter().any(|f| calls_region_free(&f.body))
        || std::env::var_os("AGI_REGION_UNCHECKED").is_some()
    {
        return errors;
    }
    let (effects, fields, values_store_globally) = analyse(program);
    let valued = valued_functions(program);
    let functions: HashSet<&str> = program.functions.iter().map(|f| f.name.as_str()).collect();
    let numbers = number_globals(program);
    let globals: HashSet<&str> = program.globals.iter().map(|g| g.name.as_str()).collect();
    for function in program
        .functions
        .iter()
        .filter(|f| calls_region_free(&f.body))
    {
        let name = &function.name;
        let find = |call: &str| -> Vec<usize> {
            function
                .body
                .iter()
                .enumerate()
                .filter(|(_, st)| top_call(st).is_some_and(|(c, _, _)| c == call))
                .map(|(i, _)| i)
                .collect()
        };
        let (begins, switches, frees) = (
            find("region_begin"),
            find("region_switch"),
            find("region_free"),
        );
        if begins.len() != 1
            || switches.len() != 1
            || frees.len() != 1
            || !(begins[0] < switches[0] && switches[0] < frees[0])
        {
            errors.push((
                format!("`{name}`: a region function needs `let r = region_begin()`, `let inner = region_switch(r)` and `region_free(inner, r)`, each once, as statements of its body and in that order"),
                function.span,
            ));
            continue;
        }
        let (begin, switch, free) = (begins[0], switches[0], frees[0]);
        for stmt in &function.body[begin + 1..free] {
            if let Some(span) = returns_in(std::slice::from_ref(stmt)) {
                errors.push((format!("`{name}` returns before region_free: what it returns may be memory of the region, and the region is not released"), span));
            }
        }
        // Following memory through every call is still too imprecise for
        // std.sql (whole numbers read from structs count as addresses), so
        // that part runs only when asked.
        if std::env::var_os("AGILANG_REGION_STRICT").is_none() {
            continue;
        }
        let mark = top_call(&function.body[begin]).and_then(|(_, _, n)| n);
        let inner = top_call(&function.body[switch]).and_then(|(_, _, n)| n);
        let switch_ok = matches!(top_call(&function.body[switch]), Some((_, [HirExpr::Identifier(m, ..)], _)) if Some(m.as_str()) == mark);
        let free_ok = matches!(top_call(&function.body[free]), Some((_, [HirExpr::Identifier(i, ..), HirExpr::Identifier(m, ..)], _)) if Some(i.as_str()) == inner && Some(m.as_str()) == mark);
        if mark.is_none() || inner.is_none() || !switch_ok || !free_ok {
            errors.push((
                format!("`{name}`: region_switch must take the mark of region_begin, and region_free the value of region_switch and the mark"),
                function.span,
            ));
            continue;
        }
        let mut finder = Finder {
            fields: &fields,
            new_fields: HashMap::new(),
            name: function.name.clone(),
            params: function.params.len(),
            valued: &valued,
            program,
            functions: &functions,
            globals: &globals,
            numbers: &numbers,
            effects: &effects,
            values_store_globally,
            locals: HashMap::new(),
            externs: program.externs.iter().map(|e| e.name.clone()).collect(),
            effect: Effect::default(),
            own_boxes: BTreeSet::new(),
            trace: false,
        };
        finder.seed(function);
        let mut snapshot: HashMap<String, Local> = HashMap::new();
        for (at, stmt) in function.body.iter().enumerate() {
            let before = finder.effect.stores.clone();
            loop {
                let locals = finder.locals.clone();
                finder.statement(stmt);
                if locals == finder.locals {
                    break;
                }
            }
            let new: Vec<(usize, usize)> =
                finder.effect.stores.difference(&before).copied().collect();
            if at == begin {
                snapshot = finder.locals.clone();
            } else if at > begin && at < switch {
                for (b, f) in &new {
                    if *f == OWN || *f == REGION {
                        errors.push((format!("`{name}`: memory made in the region may be kept in {} after the region is released", describe(*b, function)), stmt_span(stmt)));
                    }
                }
            } else if at == switch {
                // What variables got in the region is the region's memory.
                for (var, local) in finder.locals.iter_mut() {
                    let old = snapshot.get(var).cloned().unwrap_or_default();
                    let grew = |now: &Places, was: &Places| now.difference(was).any(|m| *m == OWN);
                    if grew(&local.from, &old.from)
                        || grew(&local.contents, &old.contents)
                        || grew(&local.texts, &old.texts)
                    {
                        for set in [&mut local.from, &mut local.contents, &mut local.texts] {
                            if set.remove(&OWN) {
                                set.insert(REGION);
                            }
                        }
                    }
                }
            } else if at > switch && at < free {
                for (b, f) in &new {
                    if *f == REGION {
                        errors.push((format!("`{name}`: memory of the region is kept in {} (copy it after region_switch instead)", describe(*b, function)), stmt_span(stmt)));
                    }
                }
            } else if at > free {
                let mut used = false;
                visit_body(
                    std::slice::from_ref(stmt),
                    &mut |e| {
                        if let HirExpr::Identifier(v, ty, _) = e {
                            if !leads_nowhere(program, ty)
                                && finder
                                    .locals
                                    .get(v)
                                    .is_some_and(|l| l.all().contains(&REGION))
                            {
                                used = true;
                            }
                        }
                    },
                    &mut |_| {},
                );
                if used {
                    errors.push((
                        format!("`{name}` uses memory of its region after region_free"),
                        stmt_span(stmt),
                    ));
                }
            }
            if at > switch {
                if let HirStmt::Return {
                    value: Some(v),
                    span,
                } = stmt
                {
                    if finder.markers(v).contains(&REGION) {
                        errors.push((format!("`{name}` returns memory of its region"), *span));
                    }
                }
            }
        }
    }
    errors
}
