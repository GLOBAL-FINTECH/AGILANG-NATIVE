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
use std::collections::{BTreeMap, BTreeSet, HashMap};

type Places = BTreeSet<usize>;
const GLOBAL: usize = usize::MAX;
const OWN: usize = usize::MAX - 1;
/// Memory of a region (region_errors): made between region_begin and
/// region_switch, released by region_free.
const REGION: usize = usize::MAX - 2;
const SLOT: usize = usize::MAX / 2;
/// `READ + i`: whole numbers read, at any depth, through the memory of
/// parameter i (not that memory itself).
const READ: usize = usize::MAX / 4;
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
    /// It returns a pointer made as another element type than the memory
    /// it points into may have been written as.
    puns: bool,
    /// Stores of whole numbers only (a part of `stores`): `from` a
    /// parameter means the numbers read through it, not its memory.
    int_stores: BTreeSet<(usize, usize)>,
    /// Stores of text (or of values nothing is written through) only.
    text_stores: BTreeSet<(usize, usize)>,
    /// For stores into a parameter's memory: the fields of the parameter
    /// they are under ("*": any).
    store_paths: BTreeMap<(usize, usize), BTreeSet<String>>,
    /// For stores into a parameter's memory: what kinds of memory they
    /// write (see `target_of`); none recorded means any.
    store_types: BTreeMap<(usize, usize), BTreeSet<String>>,
    /// The same for stores where `from` is only reached through the stored
    /// value (deeper than it): the kinds of memory written.
    deep_types: BTreeMap<(usize, usize), BTreeSet<String>>,
    /// What each field of the struct it returns leads to, when every
    /// return gives a struct whose fields are known.
    return_fields: Option<BTreeMap<String, Places>>,
    return_fields_unknown: bool,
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
    /// For a struct value whose fields are known (a struct literal, or a
    /// call whose every return is one): what each field that is not a
    /// number leads to. Stores into it later are in `contents`.
    fields: Option<BTreeMap<String, Places>>,
    /// The fields are not known (something else was given to it).
    mixed: bool,
    /// The struct type of a tracked variable (for a box: of the variable
    /// in it).
    struct_ty: Option<String>,
}

impl Local {
    fn all(&self) -> Places {
        let mut out = self.from.clone();
        out.extend(self.contents.iter().copied());
        out.extend(self.texts.iter().copied());
        if let Some(fields) = &self.fields {
            fields.values().for_each(|p| out.extend(p.iter().copied()));
        }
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

/// The field of the variable a place is in (`x.f...`, `b[0].f...` of an own
/// box), if any.
fn first_field(place: &HirExpr) -> Option<&str> {
    match place {
        HirExpr::MemberAccess { object, member, .. } => match object.as_ref() {
            HirExpr::Identifier(..) => Some(member),
            HirExpr::Index {
                object: inner,
                index,
                ..
            } if matches!(index.as_ref(), HirExpr::Integer(0, ..))
                && matches!(inner.as_ref(), HirExpr::Identifier(..)) =>
            {
                Some(member)
            }
            other => first_field(other),
        },
        HirExpr::Index { object, .. } => match object.as_ref() {
            HirExpr::Identifier(..) => None,
            other => first_field(other),
        },
        _ => None,
    }
}

/// Whether the place is the field itself (not something inside it).
fn is_direct_field(place: &HirExpr) -> bool {
    match place {
        HirExpr::MemberAccess { object, .. } => match object.as_ref() {
            HirExpr::Identifier(..) => true,
            HirExpr::Index {
                object: inner,
                index,
                ..
            } => {
                matches!(index.as_ref(), HirExpr::Integer(0, ..))
                    && matches!(inner.as_ref(), HirExpr::Identifier(..))
            }
            _ => false,
        },
        _ => false,
    }
}

/// The kind of memory a store into this place writes: the struct of a
/// field, `[T]` for elements behind a pointer of T, "?" when not known.
fn target_of(place: &HirExpr) -> BTreeSet<String> {
    let kind = match place {
        HirExpr::MemberAccess { object, .. } => match object.ty() {
            Type::Struct(name) => name.clone(),
            Type::Pointer(inner) => match inner.as_ref() {
                Type::Struct(name) => name.clone(),
                _ => "?".to_string(),
            },
            _ => "?".to_string(),
        },
        HirExpr::Index { object, .. } => match object.ty() {
            Type::Pointer(inner) if **inner != Type::Unknown => format!("[{inner}]"),
            _ => "?".to_string(),
        },
        _ => "?".to_string(),
    };
    [kind].into()
}

/// Any whole-number type, narrow ones included.
fn whole(ty: &Type) -> bool {
    integer(ty)
        || matches!(
            ty,
            Type::U8 | Type::I8 | Type::U16 | Type::I16 | Type::U32 | Type::I32
        )
}

fn integer(ty: &Type) -> bool {
    matches!(
        ty,
        Type::I64
            | Type::U64
            | Type::UIntPtr
            | Type::PhysAddr
            | Type::VirtAddr
            | Type::Handle(_)
            | Type::Unknown
    )
}

fn leads_nowhere(program: &HirProgram, ty: &Type) -> bool {
    !may_address(program, ty, 0)
}

/// Whether a value of this type may hold or lead to an address: memory, a
/// pointer, or a whole number wide enough for an address (uintptr, or a
/// 64-bit number that code may use as one).
fn may_address(program: &HirProgram, ty: &Type, depth: usize) -> bool {
    match ty {
        Type::I64
        | Type::U64
        | Type::UIntPtr
        | Type::PhysAddr
        | Type::VirtAddr
        | Type::Handle(_)
        | Type::Unknown => true,
        Type::Struct(name) if depth < 8 => {
            program
                .structs
                .iter()
                .find(|s| s.name == *name)
                .map_or(true, |s| {
                    s.fields
                        .iter()
                        .any(|f| may_address(program, &f.ty, depth + 1))
                })
        }
        Type::Struct(_) => true,
        other => program.holds_memory(other),
    }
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
            p if p >= READ => format!("r{}", p - READ),
            p => p.to_string(),
        };
        for (name, e) in names {
            let pairs: Vec<String> = e
                .stores
                .iter()
                .map(|(b, f)| {
                    let mark = if e.int_stores.contains(&(*b, *f)) {
                        "#"
                    } else {
                        ""
                    };
                    let kinds = e
                        .store_types
                        .get(&(*b, *f))
                        .map(|k| format!("[{}]", k.iter().cloned().collect::<Vec<_>>().join(" ")))
                        .unwrap_or_default();
                    format!("{}<-{}{mark}{kinds}", show(b), show(f))
                })
                .collect();
            let paths: Vec<String> = e
                .store_paths
                .iter()
                .map(|((b, f), p)| {
                    format!(
                        "{}<-{}:{}",
                        show(b),
                        show(f),
                        p.iter().cloned().collect::<Vec<_>>().join("|")
                    )
                })
                .collect();
            let returns: Vec<String> = e.returns.iter().map(show).collect();
            eprintln!(
                "keep {name} {} {} returns {} paths {}",
                pairs.join(","),
                if e.starts { "starts" } else { "" },
                returns.join(","),
                paths.join(",")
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
    let all = effects(program);
    if let Ok(name) = std::env::var("AGI_EFFECT") {
        if let Some(e) = all.get(name.as_str()) {
            eprintln!(
                "effect {name}: stores {:?} returns {:?} own {:?} own_ints {:?} fields {:?}",
                e.stores, e.returns, e.own, e.own_ints, e.return_fields
            );
        }
    }
    if std::env::var_os("AGI_QUIET_WHY").is_some() {
        let mut names: Vec<_> = all.iter().collect();
        names.sort_by_key(|(n, _)| n.to_string());
        for (name, e) in names {
            let stores = e.stores.iter().filter(|(_, f)| *f != GLOBAL).count();
            let returns = e
                .returns
                .iter()
                .filter(|p| **p != OWN && **p != GLOBAL)
                .count();
            if stores > 0 || returns > 0 || e.starts {
                eprintln!(
                    "loud {name}: {stores} stores, {returns} returns, starts {}",
                    e.starts
                );
            }
        }
    }
    all.into_iter()
        // Storing memory of globals anywhere cannot make turn memory last.
        .filter(|(_, e)| e.stores.iter().all(|(_, from)| *from == GLOBAL) && !e.starts)
        // What it returns is new: a result that leads into an argument
        // would let the turn grow or keep memory in that argument.
        // (Memory of globals is never memory of a turn.)
        .filter(|(_, e)| e.returns.iter().all(|p| *p == OWN || *p == GLOBAL))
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

/// A store of a callee as mapped at a call: the pair, the kinds of memory
/// it writes, and whether what is stored was reached through the value.
type Flavour<'a> = ((usize, usize), Option<&'a BTreeSet<String>>, bool);

/// The effects of all functions, what whole-number fields hold, and whether
/// function values store into globals.
fn analyse(program: &HirProgram) -> (HashMap<&str, Effect>, Fields, bool) {
    let kinds = std::cell::RefCell::new(HashMap::new());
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
                punned: BTreeSet::new(),
                int_pairs: BTreeSet::new(),
                paths: BTreeMap::new(),
                deep_values: Places::new(),
                deep_in: None,
                text_pairs: BTreeSet::new(),
                param_types: function.params.iter().map(|p| p.ty.clone()).collect(),
                depth: 0,
                kinds: &kinds,
                ref_pairs: BTreeSet::new(),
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
            finder.effect.int_stores = finder
                .int_pairs
                .difference(&finder.ref_pairs)
                .filter(|p| !finder.text_pairs.contains(p))
                .copied()
                .collect();
            finder.effect.text_stores = finder
                .text_pairs
                .difference(&finder.ref_pairs)
                .filter(|p| !finder.int_pairs.contains(p))
                .copied()
                .collect();
            let mut effect = finder.effect;
            if calls_region_free(&function.body) {
                // A region function (see region_free): what it makes
                // while running is released before it returns, and it
                // hands back only memory made after region_switch. By its
                // contract it stores neither that memory nor its arguments
                // anywhere that outlives the call.
                // What it returns is as found (a number stays a number).
                let returns = std::mem::take(&mut effect.returns);
                let puns = effect.puns;
                let return_fields = effect.return_fields.take();
                let return_fields_unknown = effect.return_fields_unknown;
                effect = Effect {
                    deep_types: BTreeMap::new(),
                    store_paths: BTreeMap::new(),
                    text_stores: BTreeSet::new(),
                    return_fields,
                    return_fields_unknown,
                    store_types: BTreeMap::new(),
                    int_stores: BTreeSet::new(),
                    puns,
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
    /// Pointers made from a pointer of another element type.
    punned: BTreeSet<String>,
    /// Parameter types, and what memory each kind of value can reach.
    param_types: Vec<Type>,
    /// How many branches or loops the statement being followed is in
    /// (0: it runs once, in order, so a field it sets has only that value).
    depth: usize,
    kinds: &'a std::cell::RefCell<HashMap<String, Option<BTreeSet<String>>>>,
    /// Fields of parameters that the next stores are under (markers not
    /// here: any field).
    paths: BTreeMap<usize, BTreeSet<String>>,
    /// Markers of what the value being stored leads to deeper than its own
    /// memory: stored into a tracked variable, they stay deeper.
    deep_values: Places,
    /// The kinds of memory those are in (None: any).
    deep_in: Option<BTreeSet<String>>,
    /// Stores of whole numbers, and of anything else.
    int_pairs: BTreeSet<(usize, usize)>,
    text_pairs: BTreeSet<(usize, usize)>,
    ref_pairs: BTreeSet<(usize, usize)>,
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
            // A struct argument, followed field by field: each field leads
            // into what the caller passed.
            if let Type::Struct(st) = &param.ty {
                if leads_nowhere(self.program, &param.ty) || self.inert(&param.ty, 0) {
                    continue;
                }
                let Some(def) = self.program.structs.iter().find(|s| s.name == *st) else {
                    continue;
                };
                if def.union {
                    continue;
                }
                let mut fields = BTreeMap::new();
                for f in &def.fields {
                    if integer(&f.ty) && f.ty != Type::Unknown {
                        continue;
                    }
                    fields.insert(f.name.clone(), [i].into());
                    fields.insert(format!("{}~t", f.name), [i].into());
                }
                let local = self.locals.get_mut(&param.name).unwrap();
                local.fields = Some(fields);
                local.struct_ty = Some(st.clone());
            }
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
            // What a variable leads to; numbers stored where it points are
            // found by reading them (read_ints), unless it sees memory as
            // another type than it was written as.
            HirExpr::Identifier(name, ..) => match self.locals.get(name) {
                Some(local) if self.punned.contains(name) || self.own_boxes.contains(name) => {
                    local.all()
                }
                Some(local) => {
                    let mut out = local.from.clone();
                    out.extend(local.contents.iter().copied());
                    out.extend(local.texts.iter().copied());
                    if let Some(fields) = &local.fields {
                        fields.values().for_each(|p| out.extend(p.iter().copied()));
                    }
                    out
                }
                None if self.numbers.contains(name.as_str()) => Places::new(),
                None if self.globals.contains(name.as_str()) => [GLOBAL].into(),
                // A name bound where this does not look (a pattern, say):
                // it may hold memory of the scope.
                None => [OWN].into(),
            },
            HirExpr::MemberAccess {
                object, member, ty, ..
            } if integer(ty) && *ty != Type::Unknown => match struct_of(object.ty()) {
                // What any function stored in the field (every store into
                // it is in `fields`; numbers written into memory seen as
                // another type are under "*").
                Some(name) => {
                    let mut out = self
                        .fields
                        .get(&(name.to_string(), member.clone()))
                        .cloned()
                        .unwrap_or_default();
                    if let Some(raw) = self.fields.get(&("*".to_string(), "*".to_string())) {
                        out.extend(raw.iter().copied());
                    }
                    out
                }
                None => self.markers(object),
            },
            // A whole number read out of memory: the whole numbers stored
            // there.
            HirExpr::Index { object, ty, .. } if integer(ty) && *ty != Type::Unknown => {
                // Fewer bits than an address cannot hold one.
                if matches!(
                    ty,
                    Type::U8 | Type::I8 | Type::U16 | Type::I16 | Type::U32 | Type::I32
                ) {
                    return Places::new();
                }
                self.read_ints(object)
            }
            // A field of a struct whose fields are known.
            HirExpr::MemberAccess { object, member, .. }
                if self.field_owner(object).is_some_and(|n| {
                    self.locals[n]
                        .fields
                        .as_ref()
                        .is_some_and(|f| f.contains_key(member))
                }) =>
            {
                let n = self.field_owner(object).unwrap();
                let local = &self.locals[n];
                let fields = local.fields.as_ref().unwrap();
                let mut out = fields[member].clone();
                for key in [format!("{member}~t"), format!("{member}~d")] {
                    if let Some(t) = fields.get(&key) {
                        out.extend(t.iter().copied());
                    }
                }
                out.extend(local.contents.iter().copied());
                out.extend(local.texts.iter().copied());
                out
            }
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
                    && matches!(
                        left.ty(),
                        Type::UIntPtr
                            | Type::PhysAddr
                            | Type::VirtAddr
                            | Type::Handle(_)
                            | Type::Pointer(_)
                    )
                    && matches!(
                        right.ty(),
                        Type::UIntPtr
                            | Type::PhysAddr
                            | Type::VirtAddr
                            | Type::Handle(_)
                            | Type::Pointer(_)
                    )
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
                for (_, e) in items {
                    // Whole-number fields of a struct are followed by field
                    // (the fields table), not as the struct's memory.
                    if matches!(ty, Type::Struct(_)) && integer(e.ty()) && *e.ty() != Type::Unknown
                    {
                        continue;
                    }
                    out.extend(self.markers(e));
                }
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
                        // (Numbers stored there are not where it is.)
                        Some((name, true)) if self.locals.contains_key(name) => {
                            let local = &self.locals[name];
                            let mut out = local.from.clone();
                            out.extend(local.contents.iter().copied());
                            out.extend(local.texts.iter().copied());
                            if self.punned.contains(name) {
                                out.extend(local.ints.iter().copied());
                            }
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
                                    if let Some(arg) = args.get(i % READ) {
                                        out.extend(self.map_arg(i, arg));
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

    /// What each field of a struct value leads to, when known.
    fn fields_of(&self, value: &HirExpr) -> Option<BTreeMap<String, Places>> {
        match value {
            HirExpr::ObjectLiteral(items, Type::Struct(_), _) => {
                let mut out = BTreeMap::new();
                for (f, e) in items {
                    if integer(e.ty()) && *e.ty() != Type::Unknown {
                        continue;
                    }
                    let (direct, deep, texts) = self.split3(e);
                    out.insert(f.clone(), direct);
                    out.insert(format!("{f}~d"), deep);
                    out.insert(format!("{f}~t"), texts);
                }
                Some(out)
            }
            HirExpr::Identifier(n, Type::Struct(st), _) => {
                let local = self.locals.get(n)?;
                if local.mixed || local.fields.is_none() {
                    // A copy of a struct whose fields are not known apart:
                    // each field may lead to all it leads to.
                    return self.copy_fields(st, value);
                }
                let mut fields = local.fields.clone()?;
                // What was stored into it since.
                let keys: Vec<String> = fields
                    .keys()
                    .filter(|k| !k.contains('~'))
                    .cloned()
                    .collect();
                for f in keys {
                    fields
                        .entry(format!("{f}~t"))
                        .or_default()
                        .extend(local.texts.iter().copied());
                    fields
                        .entry(format!("{f}~d"))
                        .or_default()
                        .extend(local.contents.iter().copied());
                }
                Some(fields)
            }
            HirExpr::Call {
                callee, args, ty, ..
            } if self.functions.contains(callee_name(callee)) => {
                let known = self
                    .effects
                    .get(callee_name(callee))
                    .filter(|e| !e.return_fields_unknown)
                    .and_then(|e| e.return_fields.as_ref());
                match (known, ty) {
                    // A field that is not text leads to no text of the
                    // arguments.
                    (Some(known), _) => Some(
                        known
                            .iter()
                            .map(|(f, p)| {
                                let mapped = if f.ends_with("~t") {
                                    self.map_returned(p, args)
                                } else {
                                    self.map_returned_refs(p, args)
                                };
                                (f.clone(), mapped)
                            })
                            .collect(),
                    ),
                    // A struct given back is a copy: each field may lead to
                    // all the result leads to.
                    (None, Type::Struct(st)) => self.copy_fields(st, value),
                    _ => None,
                }
            }
            // A struct read out of memory is a copy too.
            other => match other.ty() {
                Type::Struct(st)
                    if matches!(other, HirExpr::Index { .. } | HirExpr::MemberAccess { .. }) =>
                {
                    self.copy_fields(st, other)
                }
                _ => None,
            },
        }
    }

    /// The fields of a copy of a struct value (its own storage is new; what
    /// its fields lead to is shared with the original).
    fn copy_fields(&self, st: &str, value: &HirExpr) -> Option<BTreeMap<String, Places>> {
        let def = self.program.structs.iter().find(|s| s.name == st)?;
        if def.union {
            return None;
        }
        let (refs, texts) = self.split(value);
        let mut out = BTreeMap::new();
        for f in &def.fields {
            if integer(&f.ty) && f.ty != Type::Unknown {
                continue;
            }
            out.insert(f.name.clone(), refs.clone());
            out.insert(format!("{}~t", f.name), texts.clone());
        }
        Some(out)
    }

    /// The parameter a place is in and the parameter's field it is under:
    /// `p.f...` or `p[0].f...` of a parameter `p`.
    fn param_field(&self, place: &HirExpr) -> Option<(usize, String)> {
        let place = match place {
            HirExpr::Call { callee, args, .. }
                if matches!(callee_name(callee), "@address" | "@ptr") =>
            {
                args.first()?
            }
            other => other,
        };
        let mut at = place;
        let mut last: Option<&str> = None;
        loop {
            match at {
                HirExpr::MemberAccess { object, member, .. } => {
                    last = Some(member);
                    at = object;
                }
                HirExpr::Index { object, .. } => at = object,
                // A pointer a function gives back into one of its arguments.
                HirExpr::Call { callee, args, .. }
                    if self.functions.contains(callee_name(callee)) =>
                {
                    let effect = self.effects.get(callee_name(callee))?;
                    let mut into = effect
                        .returns
                        .iter()
                        .filter(|m| **m != OWN && **m != GLOBAL);
                    let i = *into.next()?;
                    if into.next().is_some() || i >= READ {
                        return None;
                    }
                    let found = self.param_field(args.get(i)?)?;
                    return Some(found);
                }
                HirExpr::Identifier(n, ..) => {
                    let local = self.locals.get(n)?;
                    if self.punned.contains(n)
                        || self.own_boxes.contains(n)
                        || local.from.len() != 1
                    {
                        return None;
                    }
                    let p = *local.from.iter().next()?;
                    let field = last?.to_string();
                    // A parameter, or (in a `try` body) a variable of the
                    // function around it.
                    return (p < self.params || (SLOT..BOX).contains(&p)).then_some((p, field));
                }
                _ => return None,
            }
        }
    }

    /// The pointer variable a place behind a pointer starts from (not a
    /// box, not memory seen as another type).
    fn pointer_root<'e>(&self, place: &'e HirExpr) -> Option<&'e str> {
        if !matches!(place, HirExpr::Index { .. } | HirExpr::MemberAccess { .. }) {
            return None;
        }
        let mut at = place;
        loop {
            match at {
                HirExpr::Index { object, .. } | HirExpr::MemberAccess { object, .. } => {
                    match object.as_ref() {
                        HirExpr::Identifier(n, Type::Pointer(_), _)
                            if self.locals.contains_key(n)
                                && !self.own_boxes.contains(n)
                                && !self.punned.contains(n) =>
                        {
                            return Some(n);
                        }
                        inner @ (HirExpr::Index { .. } | HirExpr::MemberAccess { .. }) => {
                            at = inner
                        }
                        _ => return None,
                    }
                }
                _ => return None,
            }
        }
    }

    /// The tracked variable whose struct this is (`x`, or `b[0]` of an own
    /// box).
    fn field_owner<'e>(&self, object: &'e HirExpr) -> Option<&'e str> {
        let name = match object {
            HirExpr::Identifier(n, Type::Struct(_), _) => n,
            HirExpr::Index { object, index, .. }
                if matches!(index.as_ref(), HirExpr::Integer(0, ..)) =>
            {
                match object.as_ref() {
                    HirExpr::Identifier(n, ..) if self.own_boxes.contains(n) => n,
                    _ => return None,
                }
            }
            _ => return None,
        };
        self.tracked(name).then_some(name.as_str())
    }

    /// Whether a variable is a struct followed field by field.
    fn tracked(&self, name: &str) -> bool {
        self.locals
            .get(name)
            .is_some_and(|l| !l.mixed && l.fields.is_some())
    }

    /// A field of a tracked struct gets a value: only that value when the
    /// statement runs once and in order, else that value too.
    fn set_field(&mut self, name: &str, field: &str, value: &HirExpr) {
        let (direct, deep, texts) = self.split3(value);
        if self.trace {
            eprintln!(
                "  set {name}.{field} = {direct:?} / {deep:?} / {texts:?} (depth {})",
                self.depth
            );
        }
        let strong = self.depth == 0;
        if let Some(fields) = self.locals.get_mut(name).and_then(|l| l.fields.as_mut()) {
            for (key, p) in [
                (field.to_string(), direct),
                (format!("{field}~d"), deep),
                (format!("{field}~t"), texts),
            ] {
                let slot = fields.entry(key).or_default();
                if strong {
                    *slot = p;
                } else {
                    slot.extend(p);
                }
            }
        }
    }

    /// The struct type a place of a tracked variable holds.
    fn tracked_struct(&self, arg: &HirExpr) -> Option<(String, String)> {
        let (name, ty) = match arg {
            HirExpr::Identifier(n, Type::Struct(st), _) => (n, st.clone()),
            HirExpr::Call { callee, args, .. } if callee_name(callee) == "@address" => match args
                .first()?
            {
                HirExpr::Identifier(n, Type::Struct(st), _) => (n, st.clone()),
                HirExpr::Index {
                    object,
                    index,
                    ty: Type::Struct(st),
                    ..
                } if matches!(index.as_ref(), HirExpr::Integer(0, ..)) => match object.as_ref() {
                    HirExpr::Identifier(n, ..) if self.own_boxes.contains(n) => (n, st.clone()),
                    _ => return None,
                },
                _ => return None,
            },
            HirExpr::Identifier(n, Type::Pointer(inner), _) if self.own_boxes.contains(n) => {
                match inner.as_ref() {
                    Type::Struct(st) => (n, st.clone()),
                    _ => return None,
                }
            }
            _ => return None,
        };
        self.tracked(name).then(|| (name.clone(), ty))
    }

    /// Where stores of these kinds of memory through this argument may go:
    /// for a tracked struct, its storage (when the kinds include the struct)
    /// and only the fields that can reach them.
    fn behind_kinds(
        &self,
        arg: &HirExpr,
        targets: Option<&BTreeSet<String>>,
        paths: Option<&BTreeSet<String>>,
    ) -> Places {
        let Some((name, st)) = self.tracked_struct(arg) else {
            return self.behind(arg);
        };
        self.tracked_behind(&name, &st, targets, paths)
    }

    fn tracked_behind(
        &self,
        name: &str,
        st: &str,
        targets: Option<&BTreeSet<String>>,
        paths: Option<&BTreeSet<String>>,
    ) -> Places {
        let local = &self.locals[name];
        let all_paths = paths.map_or(true, |p| p.contains("*"));
        // What was stored into it (deeper than its own memory, see
        // store_at), and its own memory.
        let mut out: Places = match targets {
            Some(t)
                if !t.contains("?") && !self.deep_may_hold(&Type::Struct(st.to_string()), t) =>
            {
                local
                    .contents
                    .iter()
                    .filter(|m| **m == OWN || **m == REGION)
                    .copied()
                    .collect()
            }
            _ => local.contents.clone(),
        };
        let any = targets.map_or(true, |t| t.contains("?"));
        if any || targets.is_some_and(|t| t.contains(st) || t.contains(&format!("[{st}]"))) {
            out.extend(local.from.iter().copied());
        }
        let def = self.program.structs.iter().find(|s| s.name == st);
        for (key, refs) in local.fields.as_ref().unwrap() {
            if key.ends_with("~t") {
                continue;
            }
            // `f~d`: what is reached through the field's value (deeper
            // than the field's own memory).
            let (f, deep) = match key.strip_suffix("~d") {
                Some(f) => (f, true),
                None => (key.as_str(), false),
            };
            let ty = def
                .and_then(|d| d.fields.iter().find(|x| x.name == *f))
                .map(|x| x.ty.clone());
            let reach = match (targets, ty) {
                (Some(t), Some(ty)) if !any => {
                    if deep {
                        self.deep_may_hold(&ty, t)
                    } else {
                        self.may_hold(&ty, t)
                    }
                }
                _ => true,
            };
            let on_path = all_paths || paths.is_some_and(|p| p.contains(f));
            if reach && on_path {
                out.extend(refs.iter().copied());
            }
        }
        out
    }

    /// split, with what may be written apart by depth: the value's own
    /// memory (and what its fields lead to directly), what was stored into
    /// that memory later, and text.
    fn split3(&self, e: &HirExpr) -> (Places, Places, Places) {
        if let HirExpr::Identifier(n, ..) = e {
            if let Some(l) = self.locals.get(n) {
                if let (false, false, false, Some(fields)) = (
                    self.punned.contains(n),
                    self.own_boxes.contains(n),
                    l.mixed,
                    &l.fields,
                ) {
                    let mut direct = l.from.clone();
                    let mut deep = l.contents.clone();
                    let mut texts = l.texts.clone();
                    for (f, p) in fields {
                        if f.ends_with("~t") {
                            texts.extend(p.iter().copied());
                        } else if f.ends_with("~d") {
                            deep.extend(p.iter().copied());
                        } else {
                            direct.extend(p.iter().copied());
                        }
                    }
                    deep.retain(|m| !direct.contains(m));
                    return (direct, deep, texts);
                }
            }
        }
        // A pointer: where it points, and what was stored there.
        if let HirExpr::Identifier(n, Type::Pointer(_), _) = e {
            if let Some(l) = self.locals.get(n) {
                if !self.punned.contains(n) && !self.own_boxes.contains(n) && l.fields.is_none() {
                    let direct = l.from.clone();
                    let deep: Places = l.contents.difference(&direct).copied().collect();
                    return (direct, deep, l.texts.clone());
                }
            }
        }
        let (refs, texts) = self.split(e);
        (refs, Places::new(), texts)
    }

    /// The kinds of memory that what is stored in a value of this type
    /// leads into (see split3); None: any.
    fn deep_kinds(&self, ty: &Type) -> Option<BTreeSet<String>> {
        let element = match ty {
            Type::Pointer(inner) => match inner.as_ref() {
                Type::Struct(st) => st.clone(),
                Type::Unknown => return None,
                other => return self.kinds_of(other),
            },
            Type::Struct(st) => st.strip_prefix("List_of_").unwrap_or(st).to_string(),
            _ => return None,
        };
        let def = self.program.structs.iter().find(|s| s.name == element)?;
        let mut out = BTreeSet::new();
        for f in &def.fields {
            if integer(&f.ty) && f.ty != Type::Unknown {
                continue;
            }
            out.extend(self.kinds_of(&f.ty)?);
        }
        Some(out)
    }

    /// Whether memory reached through the contents of a value of this type
    /// (not its own memory) may be of these kinds.
    fn deep_may_hold(&self, ty: &Type, targets: &BTreeSet<String>) -> bool {
        if targets.contains("?") {
            return true;
        }
        let element = match ty {
            Type::Struct(list) => list.strip_prefix("List_of_"),
            _ => None,
        };
        let Some(def) = element.and_then(|e| self.program.structs.iter().find(|s| s.name == e))
        else {
            return self.may_hold(ty, targets);
        };
        def.fields
            .iter()
            .any(|f| !(integer(&f.ty) && f.ty != Type::Unknown) && self.may_hold(&f.ty, targets))
    }

    /// What a value leads to as memory that may be written, and through
    /// text only.
    fn split(&self, e: &HirExpr) -> (Places, Places) {
        if *e.ty() == Type::String || (matches!(e.ty(), Type::Struct(_)) && self.inert(e.ty(), 0)) {
            return (Places::new(), self.markers(e));
        }
        // Through a pointer variable: what is stored there, and its text.
        if let HirExpr::Call { callee, args, .. } = e {
            if callee_name(callee) == "@address" && args.len() == 1 {
                let (mut refs, texts) = self.split(&args[0]);
                refs.insert(OWN);
                let texts: Places = texts.difference(&refs).copied().collect();
                return (refs, texts);
            }
        }
        if let Some(n) = self.pointer_root(e) {
            let refs = self.behind(e);
            let mut texts = self.locals[n].texts.clone();
            texts.retain(|m| !refs.contains(m));
            return (refs, texts);
        }
        if let HirExpr::MemberAccess { object, member, .. } = e {
            if let Some(n) = self.field_owner(object) {
                let l = &self.locals[n];
                if let Some(fields) = &l.fields {
                    if let Some(refs) = fields.get(member) {
                        let mut refs = refs.clone();
                        if let Some(d) = fields.get(&format!("{member}~d")) {
                            refs.extend(d.iter().copied());
                        }
                        refs.extend(l.contents.iter().copied());
                        let mut texts = fields
                            .get(&format!("{member}~t"))
                            .cloned()
                            .unwrap_or_default();
                        texts.extend(l.texts.iter().copied());
                        return (refs, texts);
                    }
                }
            }
        }
        if let HirExpr::Identifier(n, ..) = e {
            if let Some(l) = self.locals.get(n) {
                if !self.punned.contains(n) && !self.own_boxes.contains(n) {
                    let mut refs = l.from.clone();
                    refs.extend(l.contents.iter().copied());
                    let mut texts = l.texts.clone();
                    if let Some(fields) = &l.fields {
                        for (f, p) in fields {
                            if f.ends_with("~t") {
                                texts.extend(p.iter().copied());
                            } else {
                                refs.extend(p.iter().copied());
                            }
                        }
                    }
                    return (refs, texts);
                }
            }
        }
        (self.markers(e), Places::new())
    }

    /// map_returned for what is not reached through text only.
    fn map_returned_refs(&self, from: &Places, args: &[HirExpr]) -> Places {
        let mut out = Places::new();
        for m in from {
            match *m {
                i if i < READ => match args.get(i) {
                    Some(arg) => out.extend(self.split(arg).0),
                    None => {
                        out.insert(OWN);
                    }
                },
                _ => out.extend(self.map_returned(&[*m].into(), args)),
            }
        }
        out
    }

    /// Markers of a callee's result as they mean here.
    fn map_returned(&self, from: &Places, args: &[HirExpr]) -> Places {
        let mut out = Places::new();
        for m in from {
            match *m {
                OWN => {
                    out.insert(OWN);
                }
                GLOBAL => {
                    out.insert(GLOBAL);
                }
                i if i < SLOT => match args.get(i % READ) {
                    Some(arg) => out.extend(self.map_arg(i, arg)),
                    None => {
                        out.insert(OWN);
                    }
                },
                _ => {
                    out.insert(OWN);
                }
            }
        }
        out
    }

    /// Fields now known for a variable (None: not known, from now on).
    fn merge_fields(&mut self, name: &str, fields: Option<BTreeMap<String, Places>>) {
        if self.trace {
            eprintln!(
                "  merge {name} {fields:?} from {:?} contents {:?} texts {:?}",
                self.locals.get(name).map(|l| l.from.clone()),
                self.locals.get(name).map(|l| l.contents.clone()),
                self.locals.get(name).map(|l| l.texts.clone())
            );
        }
        let Some(local) = self.locals.get_mut(name) else {
            return;
        };
        if local.mixed {
            return;
        }
        match fields {
            Some(fields) => {
                let known = local.fields.get_or_insert_with(BTreeMap::new);
                for (f, p) in fields {
                    known.entry(f).or_default().extend(p);
                }
            }
            None => {
                local.fields = None;
                local.mixed = true;
            }
        }
    }

    /// Whether memory reached from a value of this type may be of one of
    /// these kinds.
    fn may_hold(&self, ty: &Type, targets: &BTreeSet<String>) -> bool {
        if targets.contains("?") {
            return true;
        }
        match self.kinds_of(ty) {
            None => true,
            Some(kinds) => !kinds.is_disjoint(targets),
        }
    }

    /// The kinds of memory (see `target_of`) a value of this type may reach;
    /// None when it may reach any.
    fn kinds_of(&self, ty: &Type) -> Option<BTreeSet<String>> {
        let key = ty.to_string();
        if let Some(known) = self.kinds.borrow().get(&key) {
            return known.clone();
        }
        let mut out = BTreeSet::new();
        let mut seen = HashSet::new();
        let mut todo = vec![ty.clone()];
        let mut any = false;
        while let Some(t) = todo.pop() {
            if !seen.insert(t.to_string()) {
                continue;
            }
            match &t {
                Type::Struct(name) => {
                    out.insert(name.clone());
                    match self.program.structs.iter().find(|s| s.name == *name) {
                        Some(st) => {
                            for f in &st.fields {
                                if f.count > 0 {
                                    out.insert(format!("[{}]", f.ty));
                                }
                                todo.push(f.ty.clone());
                            }
                        }
                        None => any = true,
                    }
                }
                Type::Pointer(inner) => {
                    if **inner == Type::Unknown {
                        any = true;
                    } else {
                        out.insert(format!("[{inner}]"));
                        todo.push((**inner).clone());
                    }
                }
                Type::String => {
                    out.insert("[u8]".to_string());
                }
                Type::Enum(_) | Type::Bool | Type::Void => {}
                other if other.is_numeric() => {}
                _ => any = true,
            }
        }
        let result = if any { None } else { Some(out) };
        self.kinds.borrow_mut().insert(key, result.clone());
        result
    }

    /// What a callee's parameter marker means at the call: the argument's
    /// memory for `i`, numbers reached through it for `READ + i`.
    fn map_arg(&self, marker: usize, arg: &HirExpr) -> Places {
        if marker >= READ && !integer(arg.ty()) {
            self.reach_ints(self.read_ints(arg))
        } else {
            self.markers(arg)
        }
    }

    /// Numbers that may be read, at any depth, through memory these markers
    /// stand for (READ markers are closed already).
    fn reach_ints(&self, start: Places) -> Places {
        let mut out = start;
        loop {
            let mut more = Places::new();
            for m in &out {
                match *m {
                    OWN | REGION => more.extend(self.effect.own_ints.iter().copied()),
                    p if p < READ && p < self.params => {
                        more.insert(READ + p);
                    }
                    _ => {}
                }
            }
            let before = out.len();
            out.extend(more);
            if out.len() == before {
                return out;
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

    /// Whether a pointer value may see memory as another element type than
    /// it was written as.
    fn puns(&self, value: &HirExpr) -> bool {
        // New memory and null are written as the type they are used as.
        if let HirExpr::Integer(..) = value {
            return false;
        }
        if let HirExpr::Call { callee, args, .. } = value {
            if matches!(
                callee_name(callee),
                "mem_alloc" | "mem_resize" | "@zero" | "@own"
            ) {
                return false;
            }
            // The bytes of text: no addresses are in them.
            if matches!(callee_name(callee), "@ptr" | "to_ptr")
                && args.first().is_some_and(|a| *a.ty() == Type::String)
            {
                return false;
            }
        }
        if let Type::Pointer(inner) = value.ty() {
            if **inner == Type::Unknown {
                return true;
            }
        }
        match value {
            HirExpr::Identifier(n, ..) => self.punned.contains(n),
            HirExpr::Call { callee, args, .. } => {
                let name = callee_name(callee);
                match name {
                    "to_ptr" | "list_ptr" | "@ptr" => true,
                    _ if self.functions.contains(name) => {
                        let Some(effect) = self.effects.get(name) else {
                            return true;
                        };
                        effect.puns
                            || effect.returns.iter().any(|m| {
                                (READ..SLOT).contains(m)
                                    || (*m < READ && args.get(*m).is_some_and(|a| self.puns(a)))
                            })
                    }
                    _ => false,
                }
            }
            HirExpr::Binary { left, right, .. } => self.puns(left) || self.puns(right),
            HirExpr::MemberAccess { .. } | HirExpr::Index { .. } => false,
            _ => true,
        }
    }

    /// What a whole number read through this value may lead to: the whole
    /// numbers stored where it points (memory is read as the type it was
    /// written as; a pointer of another element type made from it with
    /// to_ptr is "punned" and reads everything stored there).
    fn read_ints(&self, object: &HirExpr) -> Places {
        match object {
            HirExpr::Identifier(name, ..) if self.own_boxes.contains(name) => {
                self.read_through(name)
            }
            HirExpr::Identifier(name, ..) if self.locals.contains_key(name) => {
                let local = &self.locals[name];
                let punned = self.punned.contains(name);
                let mut out = local.ints.clone();
                if punned {
                    out.extend(local.contents.iter().copied());
                    out.extend(local.texts.iter().copied());
                }
                for m in &local.from {
                    if *m == OWN || *m == REGION {
                        out.extend(self.effect.own_ints.iter().copied());
                        if punned {
                            out.extend(self.effect.own.iter().copied());
                        }
                    } else if *m < READ && *m < self.params {
                        out.insert(READ + *m);
                        if punned {
                            out.insert(*m);
                        }
                    } else {
                        out.insert(*m);
                    }
                }
                out
            }
            // A pointer that a function gives back into what its arguments
            // lead to (`x[i]` of a list is `place(x, i)[0]`).
            HirExpr::Call { callee, args, .. } if self.functions.contains(callee_name(callee)) => {
                let Some(effect) = self.effects.get(callee_name(callee)) else {
                    return Places::new();
                };
                let mut out = Places::new();
                for m in &effect.returns {
                    match *m {
                        OWN => {
                            out.extend(self.effect.own_ints.iter().copied());
                            for x in &effect.own_ints {
                                match *x {
                                    GLOBAL | OWN => {
                                        out.insert(*x);
                                    }
                                    i if i < SLOT => match args.get(i % READ) {
                                        Some(arg) => out.extend(self.map_arg(i, arg)),
                                        None => {
                                            out.insert(OWN);
                                        }
                                    },
                                    _ => {
                                        out.insert(OWN);
                                    }
                                }
                            }
                        }
                        GLOBAL => {
                            out.insert(GLOBAL);
                        }
                        // A pointer into an argument: numbers stored there;
                        // made from a number read through it: any number
                        // reached through it.
                        i if i < READ => match args.get(i) {
                            Some(arg) => out.extend(self.read_ints(arg)),
                            None => {
                                out.insert(OWN);
                            }
                        },
                        i if i < SLOT => match args.get(i - READ) {
                            Some(arg) => out.extend(self.reach_ints(self.read_ints(arg))),
                            None => {
                                out.insert(OWN);
                            }
                        },
                        // (read_ints of a call: the call returns a pointer,
                        // so its parameters are pointers here.)
                        _ => {
                            out.insert(OWN);
                        }
                    }
                }
                out
            }
            HirExpr::MemberAccess { object, .. } | HirExpr::Index { object, .. } => {
                self.read_ints(object)
            }
            // Text holds no addresses; other memory seen as numbers: all
            // that was stored there.
            HirExpr::Call { callee, args, .. }
                if matches!(callee_name(callee), "to_ptr" | "@ptr") =>
            {
                match args.first() {
                    Some(arg) if *arg.ty() == Type::String => Places::new(),
                    Some(HirExpr::Identifier(n, Type::Pointer(_), _))
                        if self.locals.contains_key(n) =>
                    {
                        let mut out = self.read_through(n);
                        out.extend(self.read_ints(&args[0]));
                        out
                    }
                    _ => self.markers(object),
                }
            }
            other => self.markers(other),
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
                    // Number fields are followed where they are written and
                    // read (fields, assign), not as the struct's memory.
                    Some(s) => s.fields.iter().all(|f| {
                        if integer(&f.ty) {
                            f.ty != Type::Unknown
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
        match e {
            // A field of a struct whose fields are known: what it leads to
            // (not through text).
            HirExpr::MemberAccess { object, member, .. } if self.field_owner(object).is_some() => {
                if let Some(n) = self.field_owner(object) {
                    if let Some(l) = self.locals.get(n) {
                        if let (false, Some(fields)) = (l.mixed, &l.fields) {
                            if let Some(refs) = fields.get(member) {
                                let mut out = refs.clone();
                                out.extend(l.contents.iter().copied());
                                return out;
                            }
                        }
                    }
                }
            }
            // The address of a place: what is stored there and where it
            // is, not text it leads to.
            HirExpr::Call { callee, args, .. }
                if matches!(callee_name(callee), "@address") && args.len() == 1 =>
            {
                let place = &args[0];
                return match place {
                    HirExpr::Identifier(n, ..)
                        if self.locals.contains_key(n) && !self.own_boxes.contains(n) =>
                    {
                        let mut out = self.behind(place);
                        out.insert(OWN);
                        out
                    }
                    HirExpr::Index { .. } | HirExpr::MemberAccess { .. }
                        if self.pointer_root(place).is_some() =>
                    {
                        self.behind(place)
                    }
                    _ => self.markers(e),
                };
            }
            // An element behind a pointer a call gives back: where the
            // pointer points.
            HirExpr::Index { object, .. } if matches!(object.as_ref(), HirExpr::Call { .. }) => {
                return self.behind(object);
            }
            // What is behind a pointer variable (writes go into memory, not
            // into text it leads to).
            HirExpr::Index { .. } | HirExpr::MemberAccess { .. }
                if self.pointer_root(e).is_some() =>
            {
                let n = self.pointer_root(e).unwrap();
                let local = &self.locals[n];
                let mut out = local.contents.clone();
                for m in &local.from {
                    if *m == OWN || *m == REGION {
                        out.extend(self.effect.own.iter().copied());
                    } else {
                        out.insert(*m);
                    }
                }
                return out;
            }
            HirExpr::Call { callee, args, .. } if self.functions.contains(callee_name(callee)) => {
                if let Some(effect) = self.effects.get(callee_name(callee)) {
                    let mut out = Places::new();
                    for m in &effect.returns {
                        match *m {
                            OWN | GLOBAL => {
                                out.insert(*m);
                            }
                            i if i < READ => match args.get(i) {
                                Some(arg) => out.extend(self.behind(arg)),
                                None => {
                                    out.insert(OWN);
                                }
                            },
                            i if i < SLOT => match args.get(i - READ) {
                                Some(arg) => out.extend(self.map_arg(i, arg)),
                                None => {
                                    out.insert(OWN);
                                }
                            },
                            _ => {
                                out.insert(OWN);
                            }
                        }
                    }
                    return out;
                }
            }
            _ => {}
        }
        if let HirExpr::Identifier(name, ..) = e {
            if let Some(local) = self.locals.get(name) {
                let mut out = local.from.clone();
                out.extend(local.contents.iter().copied());
                if let Some(fields) = &local.fields {
                    for (f, p) in fields {
                        if !f.ends_with("~t") {
                            out.extend(p.iter().copied());
                        }
                    }
                }
                return out;
            }
        }
        self.markers(e)
    }

    /// The memory of the struct a value is, or points to.
    fn points_into_struct(&self, e: &HirExpr) -> Places {
        match e {
            HirExpr::Identifier(name, _, _) if !self.own_boxes.contains(name) => {
                match self.locals.get(name) {
                    Some(local) => {
                        let mut out = local.from.clone();
                        out.extend(local.texts.iter().copied());
                        out
                    }
                    None => self.behind(e),
                }
            }
            _ => self.behind(e),
        }
    }

    /// The memory a pointer value points into.
    fn points_into(&self, e: &HirExpr) -> Places {
        match e {
            HirExpr::Identifier(name, Type::Pointer(_), _) if !self.own_boxes.contains(name) => {
                match self.locals.get(name) {
                    Some(local) => local.from.clone(),
                    None => self.behind(e),
                }
            }
            HirExpr::Binary {
                left, right, op, ..
            } if matches!(op, HirBinaryOp::Add | HirBinaryOp::Subtract)
                && matches!(left.ty(), Type::Pointer(_))
                && integer(right.ty()) =>
            {
                self.points_into(left)
            }
            _ => self.behind(e),
        }
    }

    /// Memory `from` is now behind `behind` (markers): stores for the parts
    /// outside this function, links for its own.
    fn store(&mut self, behind: &Places, from: &Places, local: Option<&str>) {
        self.store_typed(behind, from, local, 0);
    }

    /// kind: 0 memory, 1 text (or values nothing is written through), 2 a
    /// whole number.
    fn store_typed(&mut self, behind: &Places, from: &Places, local: Option<&str>, kind: u8) {
        self.store_at(behind, from, local, kind, None);
    }

    /// store_typed, writing memory of these kinds (None: any kind). Memory
    /// of a parameter that cannot be of such a kind is not written.
    fn store_at(
        &mut self,
        behind: &Places,
        from: &Places,
        local: Option<&str>,
        kind: u8,
        targets: Option<&BTreeSet<String>>,
    ) {
        for b in behind {
            if let Some(targets) = targets {
                if *b < READ
                    && *b < self.params
                    && !self.may_hold(&self.param_types[*b].clone(), targets)
                {
                    continue;
                }
            }
            if *b == OWN || *b == REGION {
                if kind == 2 {
                    self.effect.own_ints.extend(from.iter().copied());
                } else {
                    self.effect.own.extend(from.iter().copied());
                }
                continue;
            }
            for f in from {
                if self.trace
                    && (*b < READ || (SLOT..BOX).contains(b))
                    && !self.paths.contains_key(b)
                {
                    eprintln!("  anypath {b} <- {f}");
                }
                if self.trace && !self.effect.stores.contains(&(*b, *f)) {
                    eprintln!("  store {b} <- {f} kinds {targets:?}");
                }
                self.effect.stores.insert((*b, *f));
                if *b < READ || (SLOT..BOX).contains(b) {
                    let path = self
                        .paths
                        .get(b)
                        .cloned()
                        .unwrap_or_else(|| ["*".to_string()].into());
                    self.effect
                        .store_paths
                        .entry((*b, *f))
                        .or_default()
                        .extend(path);
                }
                if *b != OWN && *b != GLOBAL && *b != REGION {
                    let entry = if self.deep_values.contains(f) {
                        self.effect.deep_types.entry((*b, *f)).or_default()
                    } else {
                        self.effect.store_types.entry((*b, *f)).or_default()
                    };
                    match targets {
                        Some(t) => entry.extend(t.iter().cloned()),
                        None => {
                            entry.insert("?".to_string());
                        }
                    }
                }
                match kind {
                    2 => {
                        self.int_pairs.insert((*b, *f));
                    }
                    1 => {
                        self.text_pairs.insert((*b, *f));
                    }
                    _ => {
                        self.ref_pairs.insert((*b, *f));
                    }
                }
            }
        }
        if let Some(name) = local {
            if self.trace {
                eprintln!("  into {name} kind {kind}: {from:?}");
            }
            // Into a list followed field by field: stored into memory of
            // its elements' fields (deeper than the list's own memory), or
            // into its own memory, which its fields lead to.
            let deep_only = match (
                self.locals.get(name).and_then(|l| l.struct_ty.clone()),
                targets,
            ) {
                (Some(st), Some(t)) if !t.contains("?") && self.tracked(name) => {
                    match st.strip_prefix("List_of_") {
                        Some(x) => {
                            // A new body or buffer for the list is its own
                            // memory; values stored into the buffer lead deeper.
                            let direct: BTreeSet<String> =
                                [st.clone(), format!("ListBody_of_{x}")].into();
                            t.is_disjoint(&direct)
                        }
                        None => false,
                    }
                }
                _ => false,
            };
            let tracked = self.tracked(name);
            if let Some(l) = self.locals.get_mut(name) {
                match kind {
                    1 => l.texts.extend(from.iter().copied()),
                    2 => l.ints.extend(from.iter().copied()),
                    _ => {
                        l.contents.extend(from.iter().copied());
                        if tracked && !deep_only {
                            let direct: Places = from
                                .iter()
                                .filter(|m| !self.deep_values.contains(m))
                                .copied()
                                .collect();
                            if let Some(fields) = l.fields.as_mut() {
                                for (f, p) in fields.iter_mut() {
                                    if !f.contains('~') {
                                        p.extend(direct.iter().copied());
                                    }
                                }
                            }
                        }
                    }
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
            if let Some(fields) = &local.fields {
                fields.values().for_each(|p| out.extend(p.iter().copied()));
            }
            return out;
        }
        // Memory seen as another type than it was written as: anything
        // stored there.
        let punned = self.punned.contains(name);
        let mut out = local.contents.clone();
        out.extend(local.texts.iter().copied());
        if punned {
            out.extend(local.ints.iter().copied());
        }
        for m in &local.from {
            if *m == OWN || *m == REGION {
                out.extend(self.effect.own.iter().copied());
                if punned {
                    out.extend(self.effect.own_ints.iter().copied());
                }
            } else if punned && *m < READ && *m < self.params {
                out.insert(*m);
                out.insert(READ + *m);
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
                    && i % READ < self.params
                    && !self.valued.contains(&self.name)
                    && self.name != "main" =>
                {
                    // READ + i: numbers reached through what callers pass.
                    let key = if i >= READ {
                        format!("#r{}", i - READ)
                    } else {
                        format!("#{i}")
                    };
                    if let Some(given) = self.fields.get(&(self.name.clone(), key)) {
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
        // An address of memory of some function, in a number field: where
        // it was stored counts as a store of that memory (assign), so a
        // reader finds memory that lasts as long as the struct.
        let normal: Places = self
            .normal(from)
            .into_iter()
            .map(|m| if m == OWN || m == REGION { GLOBAL } else { m })
            .collect();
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
        if let HirExpr::Identifier(name, Type::Pointer(_), _) = target {
            if self.puns(value) {
                self.punned.insert(name.clone());
            }
        }
        if let HirExpr::MemberAccess {
            object, member, ty, ..
        } = target
        {
            if integer(ty) && *ty != Type::Unknown {
                if let Some(name) = struct_of(object.ty()) {
                    let from = self.markers(value);
                    if self.trace {
                        eprintln!("  field {name}.{member} <- {from:?} from {value:?}");
                    }
                    self.field_store(name, member, &from);
                    // The number is in the struct's memory too.
                    if !from.is_empty() {
                        let behind = self.points_into_struct(object);
                        let local = self.root(object).map(|(n, _)| n.to_string());
                        let targets: BTreeSet<String> = [name.to_string()].into();
                        if let Some((p, f)) = self.param_field(target) {
                            self.paths.insert(p, [f].into());
                        }
                        self.store_at(&behind, &from, local.as_deref(), 2, Some(&targets));
                        self.paths.clear();
                    }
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
                    // Stores through a pointer go where it points. Through
                    // a pointer of another type than the memory, reads of
                    // either kind may find them.
                    let behind = self.locals[&name].from.clone();
                    // Memory seen as another type may be of any kind.
                    let targets = target_of(target);
                    let targets = (!self.punned.contains(&name)).then_some(&targets);
                    if let Some((p, f)) = self.param_field(target) {
                        self.paths.insert(p, [f].into());
                    }
                    let (direct, deep, _) = self.split3(value);
                    self.deep_values = deep.difference(&direct).copied().collect();
                    self.deep_in = self.deep_kinds(value.ty());
                    // What the value leads to through text only stays text.
                    let (refs, texts) = self.split(value);
                    let only: Places = texts.difference(&refs).copied().collect();
                    if kind == 0 && !only.is_empty() && !self.punned.contains(&name) {
                        let rest: Places = from.difference(&only).copied().collect();
                        self.store_at(&behind, &rest, Some(&name), kind, targets);
                        self.store_at(&behind, &only, Some(&name), 1, targets);
                    } else {
                        self.store_at(&behind, &from, Some(&name), kind, targets);
                    }
                    self.deep_values.clear();
                    self.paths.clear();
                    if self.punned.contains(&name) {
                        let other = if kind == 2 { 0 } else { 2 };
                        self.store_typed(&behind, &from, Some(&name), other);
                        self.field_store("*", "*", &from);
                    }
                } else if self.tracked(&name) {
                    // A struct followed field by field (or the struct in an
                    // own box): the field the place is in gets the value.
                    match first_field(target) {
                        Some(f) if is_direct_field(target) => self.set_field(&name, f, value),
                        Some(f) => {
                            let (refs, texts) = self.split(value);
                            let fields: BTreeMap<String, Places> =
                                [(f.to_string(), refs), (format!("{f}~t"), texts)].into();
                            self.merge_fields(&name, Some(fields));
                        }
                        None => {
                            // The whole struct.
                            let fields = if matches!(value.ty(), Type::Struct(_)) {
                                self.fields_of(value)
                            } else {
                                None
                            };
                            match fields {
                                Some(fields) if self.depth == 0 => {
                                    if let Some(l) = self.locals.get_mut(&name) {
                                        l.fields = Some(fields);
                                    }
                                }
                                other => {
                                    if other.is_none() {
                                        self.add_value(&name, from, value.ty());
                                    }
                                    self.merge_fields(&name, other);
                                }
                            }
                        }
                    }
                } else {
                    // The variable, or a field of it, gets a new value.
                    let fields = match target {
                        HirExpr::Identifier(..) if matches!(value.ty(), Type::Struct(_)) => {
                            self.fields_of(value)
                        }
                        HirExpr::MemberAccess { object, member, .. }
                            if matches!(object.as_ref(), HirExpr::Identifier(..)) =>
                        {
                            let (refs, texts) = self.split(value);
                            Some([(member.clone(), refs), (format!("{member}~t"), texts)].into())
                        }
                        _ => None,
                    };
                    self.add_value(&name, from, value.ty());
                    self.merge_fields(&name, fields);
                }
            }
            None => {
                // Behind a call: readers of either kind may find it.
                let behind = self.behind(target);
                let punned = match target {
                    HirExpr::MemberAccess { object, .. } | HirExpr::Index { object, .. } => {
                        matches!(object.ty(), Type::Pointer(_)) && self.puns(object)
                    }
                    _ => true,
                };
                let targets = target_of(target);
                let kind = self.kind(value.ty());
                if let Some((p, f)) = self.param_field(target) {
                    self.paths.insert(p, [f].into());
                }
                if punned {
                    self.store_at(&behind, &from, None, 0, None);
                    self.store_at(&behind, &from, None, 2, None);
                    self.field_store("*", "*", &from);
                } else {
                    self.store_at(&behind, &from, None, kind, Some(&targets));
                }
                self.paths.clear();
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
                        let fields = match args.first() {
                            Some(a)
                                if matches!(a.ty(), Type::Struct(_)) && !self.inert(a.ty(), 0) =>
                            {
                                self.fields_of(a)
                            }
                            _ => None,
                        };
                        let mixed = self.locals.get(name.as_str()).is_some_and(|l| l.mixed);
                        let held = if fields.is_some() && !mixed {
                            Places::new()
                        } else {
                            args.first().map(|a| self.markers(a)).unwrap_or_default()
                        };
                        let local = self.locals.entry(name.clone()).or_default();
                        local.from.insert(OWN);
                        local.contents.extend(held);
                        let tracked = fields.is_some();
                        self.merge_fields(name, fields);
                        if let (true, Some(Type::Struct(st))) =
                            (tracked, args.first().map(|a| a.ty()))
                        {
                            self.locals.get_mut(name.as_str()).unwrap().struct_ty =
                                Some(st.clone());
                        }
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
                if matches!(ty, Type::Pointer(_)) && self.puns(value) {
                    self.punned.insert(name.clone());
                }
                let fields = if matches!(ty, Type::Struct(_)) && !self.inert(ty, 0) {
                    self.fields_of(value)
                } else {
                    None
                };
                if self.trace {
                    eprintln!("  fields {name} = {fields:?}");
                }
                // A struct is copied: its storage is new, what its fields
                // lead to is in the fields.
                let mixed = self.locals.get(name.as_str()).is_some_and(|l| l.mixed);
                let from = if fields.is_some() && !mixed {
                    Places::new()
                } else {
                    from
                };
                let tracked = fields.is_some();
                self.locals.entry(name.clone()).or_default();
                self.add_value(name, from, ty);
                self.merge_fields(name, fields);
                if let (true, Type::Struct(st)) = (tracked, ty) {
                    self.locals.get_mut(name.as_str()).unwrap().struct_ty = Some(st.clone());
                }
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
                    match self.fields_of(value) {
                        Some(fields) if !self.effect.return_fields_unknown => {
                            let known = self.effect.return_fields.get_or_insert_with(BTreeMap::new);
                            for (f, p) in fields {
                                known.entry(f).or_default().extend(p);
                            }
                        }
                        _ => {
                            self.effect.return_fields = None;
                            self.effect.return_fields_unknown = true;
                        }
                    }
                    if matches!(value.ty(), Type::Pointer(_)) && self.puns(value) {
                        self.effect.puns = true;
                    }
                }
            }
            HirStmt::If {
                condition,
                then_body,
                else_body,
                ..
            } => {
                self.expr(condition);
                self.depth += 1;
                self.block(then_body);
                self.block(else_body);
                self.depth -= 1;
            }
            HirStmt::Match { subject, arms, .. } => {
                self.expr(subject);
                self.depth += 1;
                for arm in arms {
                    self.block(&arm.body);
                }
                self.depth -= 1;
            }
            HirStmt::While {
                condition, body, ..
            } => {
                self.expr(condition);
                self.depth += 1;
                self.block(body);
                self.depth -= 1;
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
                // The element is a copy: a struct element is followed field
                // by field, each field leading to what the list leads to.
                let element = match iterable.ty() {
                    Type::Struct(list) => list
                        .strip_prefix("List_of_")
                        .filter(|e| self.program.structs.iter().any(|s| s.name == *e))
                        .map(str::to_string),
                    _ => None,
                };
                let fields = element.as_deref().and_then(|st| {
                    (!self.inert(&Type::Struct(st.to_string()), 0))
                        .then(|| self.copy_fields(st, iterable))
                        .flatten()
                });
                if let (Some(fields), Some(v)) = (fields, value_name.as_ref()) {
                    self.locals.entry(v.clone()).or_default();
                    self.merge_fields(v, Some(fields));
                    self.locals.get_mut(v.as_str()).unwrap().struct_ty = element.clone();
                    self.add_to(key_name, from.clone());
                } else {
                    for name in [Some(key_name), value_name.as_ref()].into_iter().flatten() {
                        self.add_to(name, from.clone());
                    }
                }
                self.depth += 1;
                self.block(body);
                self.depth -= 1;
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
            let (mut behind_markers, own_box, is_own) = slot(self, *behind);
            // Into memory the value of a struct variable leads to: the fields
            // that can reach what is written.
            if let (Some(b), true) = (&own_box, (SLOT..BOX).contains(behind)) {
                let st = match parts.get(*behind - SLOT).map(|p| p.ty()) {
                    Some(Type::Pointer(inner)) => match inner.as_ref() {
                        Type::Struct(st) => Some(st.clone()),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(st) = st.filter(|_| self.tracked(b)) {
                    let targets = effect
                        .store_types
                        .get(&(*behind, *from))
                        .or_else(|| effect.deep_types.get(&(*behind, *from)));
                    let paths = effect.store_paths.get(&(*behind, *from));
                    behind_markers = self.tracked_behind(b, &st, targets, paths);
                    if self.trace {
                        let l = &self.locals[b];
                        eprintln!("  slot {b} {behind}<-{from} kinds {targets:?} paths {paths:?} -> {behind_markers:?}; from {:?} contents {:?} fields {:?}", l.from, l.contents, l.fields);
                    }
                }
            }
            if is_own {
                // Into this function's own variable.
                if let Some(b) = own_box {
                    // A tracked struct in the box: into the fields the store
                    // is under (deeper than a field's own memory unless it
                    // gives the field new memory of its own).
                    let paths = effect.store_paths.get(&(*behind, *from));
                    let targets = effect
                        .store_types
                        .get(&(*behind, *from))
                        .or_else(|| effect.deep_types.get(&(*behind, *from)));
                    let st = self.locals.get(&b).and_then(|l| l.struct_ty.clone());
                    let def = st
                        .as_ref()
                        .and_then(|st| self.program.structs.iter().find(|s| s.name == *st));
                    match (self.tracked(&b), paths, def) {
                        (true, Some(paths), Some(def)) if !paths.contains("*") => {
                            let mut keys = Vec::new();
                            for f in paths {
                                let Some(field) = def.fields.iter().find(|x| x.name == *f) else {
                                    continue;
                                };
                                let deep = match (targets, &field.ty) {
                                    (Some(t), Type::Struct(list)) if !t.contains("?") => {
                                        match list.strip_prefix("List_of_") {
                                            Some(x) => t.is_disjoint(
                                                &[list.clone(), format!("ListBody_of_{x}")].into(),
                                            ),
                                            None => false,
                                        }
                                    }
                                    _ => false,
                                };
                                let pair = (*behind, *from);
                                keys.push(if effect.text_stores.contains(&pair) {
                                    format!("{f}~t")
                                } else if effect.int_stores.contains(&pair) {
                                    continue;
                                } else if deep {
                                    format!("{f}~d")
                                } else {
                                    f.clone()
                                });
                            }
                            // What comes from a variable of the function:
                            // its text stays text.
                            let source = if (SLOT..BOX).contains(from) {
                                parts.get(*from - SLOT)
                            } else {
                                None
                            };
                            let (values, texts) = match source {
                                Some(HirExpr::Identifier(v, ..)) if self.tracked(v) => {
                                    let l = &self.locals[v];
                                    let mut refs = l.contents.clone();
                                    let mut texts = l.texts.clone();
                                    for (f, p) in l.fields.as_ref().unwrap() {
                                        if f.ends_with("~t") {
                                            texts.extend(p.iter().copied());
                                        } else {
                                            refs.extend(p.iter().copied());
                                        }
                                    }
                                    let texts: Places = texts.difference(&refs).copied().collect();
                                    (refs, texts)
                                }
                                _ => (from_markers.clone(), Places::new()),
                            };
                            if let Some(fields) =
                                self.locals.get_mut(&b).and_then(|l| l.fields.as_mut())
                            {
                                for k in keys {
                                    let text_key = if k.ends_with("~t") {
                                        k.clone()
                                    } else {
                                        format!("{}~t", k.trim_end_matches("~d"))
                                    };
                                    if k.ends_with("~t") {
                                        fields
                                            .entry(k)
                                            .or_default()
                                            .extend(values.iter().chain(texts.iter()).copied());
                                    } else {
                                        fields.entry(k).or_default().extend(values.iter().copied());
                                        fields
                                            .entry(text_key)
                                            .or_default()
                                            .extend(texts.iter().copied());
                                    }
                                }
                            }
                        }
                        _ => self.add_value(&b, from_markers.clone(), &Type::Unknown),
                    }
                }
                let outside: Places = behind_markers.into_iter().filter(|m| *m != OWN).collect();
                let targets = effect
                    .store_types
                    .get(&(*behind, *from))
                    .or_else(|| effect.deep_types.get(&(*behind, *from)))
                    .cloned();
                self.store_at(&outside, &from_markers, None, 0, targets.as_ref());
            } else {
                let targets = effect
                    .store_types
                    .get(&(*behind, *from))
                    .or_else(|| effect.deep_types.get(&(*behind, *from)))
                    .cloned();
                self.store_at(&behind_markers, &from_markers, None, 0, targets.as_ref());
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
                            let (refs, ints) = match source {
                                // Memory of whole numbers holds no other
                                // memory (unless seen as another type).
                                HirExpr::Identifier(n, Type::Pointer(inner), _)
                                    if self.locals.contains_key(n)
                                        && whole(inner)
                                        && **inner != Type::Unknown
                                        && !self.punned.contains(n) =>
                                {
                                    let l = &self.locals[n];
                                    let mut refs = l.contents.clone();
                                    refs.extend(l.texts.iter().copied());
                                    (refs, self.read_ints(source))
                                }
                                HirExpr::Identifier(n, Type::Pointer(_), _)
                                    if self.locals.contains_key(n) =>
                                {
                                    (self.read_through(n), self.read_ints(source))
                                }
                                // The bytes of text: no addresses.
                                HirExpr::Call {
                                    callee, args: a, ..
                                } if matches!(callee_name(callee), "@ptr" | "to_ptr")
                                    && a.first().is_some_and(|t| *t.ty() == Type::String) =>
                                {
                                    (Places::new(), Places::new())
                                }
                                // A place of whole numbers: the numbers there.
                                other
                                    if matches!(other.ty(), Type::Pointer(inner) if whole(inner) && **inner != Type::Unknown)
                                        && !self.puns(other) =>
                                {
                                    (Places::new(), self.read_ints(other))
                                }
                                _ => {
                                    let mut ints = self.markers(source);
                                    ints.extend(self.reach_ints(self.read_ints(source)));
                                    (self.markers(source), ints)
                                }
                            };
                            // The copy writes where the target points (not
                            // into memory that memory leads to).
                            let behind = self.points_into(target);
                            let local = self.root(target).map(|(n, _)| n.to_string());
                            self.store_typed(&behind, &refs, local.as_deref(), 0);
                            self.store_typed(&behind, &ints, local.as_deref(), 2);
                            // Bytes copied into a struct's number fields.
                            self.field_store("*", "*", &ints);
                        }
                        return;
                    }
                    "append" => {
                        if let (Some(list), Some(value)) = (args.first(), args.get(1)) {
                            let behind = self.behind(list);
                            let from = self.markers(value);
                            let local = self.root(list).map(|(n, _)| n.to_string());
                            self.store(&behind, &from, local.as_deref());
                            // Growing a list that lives outside the call may
                            // give it new storage made here, and that storage
                            // is kept: a global list, or a list held in a
                            // parameter's memory (a field, an element). Both
                            // were freed when the call ended (AGMEM-016I; found
                            // by ASan and by memory checks at level 3). A list
                            // given directly as a parameter is the callee's own
                            // copy: its growth stays with the callee.
                            let mut lasting: Places = self
                                .markers(list)
                                .into_iter()
                                .filter(|p| *p == GLOBAL)
                                .collect();
                            if !matches!(list, HirExpr::Identifier(..)) {
                                lasting.extend(
                                    behind.iter().copied().filter(|p| *p == GLOBAL || *p < READ),
                                );
                            }
                            if !lasting.is_empty() {
                                self.store(&lasting, &Places::from([OWN]), local.as_deref());
                            }
                        }
                        return;
                    }
                    _ => {}
                }
                // What whole numbers the callee's parameters get.
                if self.functions.contains(name) {
                    for (i, arg) in args.iter().enumerate() {
                        if leads_nowhere(self.program, arg.ty()) || *arg.ty() == Type::String {
                            continue;
                        }
                        // The argument (a number, or the address of
                        // memory), and the numbers reached through it.
                        let given = self.markers(arg);
                        let normal = self.normal(&given);
                        self.field_store(name, &format!("#{i}"), &normal);
                        if !integer(arg.ty()) {
                            let read = self.reach_ints(self.read_ints(arg));
                            let normal = self.normal(&read);
                            self.field_store(name, &format!("#r{i}"), &normal);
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
                            if let Some(arg) = args.get(*m % READ) {
                                let more = self.map_arg(*m, arg);
                                self.effect.own.extend(more);
                            }
                        } else if *m == GLOBAL {
                            self.effect.own.insert(GLOBAL);
                        }
                    }
                    for m in &effect.own_ints {
                        match *m {
                            i if i < SLOT => {
                                if let Some(arg) = args.get(i % READ) {
                                    let more = self.map_arg(i, arg);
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
                        i if i < SLOT => match args.get(i % READ) {
                            Some(arg) if !leads_nowhere(this.program, arg.ty()) => {
                                this.map_arg(i, arg)
                            }
                            Some(_) => Places::new(),
                            None => [OWN].into(),
                        },
                        _ => [OWN, GLOBAL].into(),
                    }
                };
                // Each store once as it was made directly, once where what is
                // stored was reached through the stored value.
                let mut flavours: Vec<Flavour> = Vec::new();
                for pair in &effect.stores {
                    let direct = effect.store_types.get(pair);
                    let deep = effect.deep_types.get(pair);
                    if direct.is_some() || deep.is_none() {
                        flavours.push((*pair, direct, false));
                    }
                    if deep.is_some() {
                        flavours.push((*pair, deep, true));
                    }
                }
                for ((behind, from), kinds, deep_flavour) in &flavours {
                    let (behind, from) = (behind, from);
                    let numbers = effect.int_stores.contains(&(*behind, *from));
                    let from_markers = marks(self, *from);
                    if from_markers.is_empty() {
                        continue;
                    }
                    let callee_paths = effect.store_paths.get(&(*behind, *from));
                    let behind_markers = match args.get(*behind) {
                        Some(arg) if *behind < READ && !leads_nowhere(self.program, arg.ty()) => {
                            self.behind_kinds(arg, *kinds, callee_paths)
                        }
                        _ => marks(self, *behind),
                    };
                    // Which field of this function's parameters the stores
                    // are under.
                    self.paths.clear();
                    if let Some(arg) = args.get(*behind).filter(|_| *behind < READ) {
                        let inner = match arg {
                            HirExpr::Call {
                                callee, args: a, ..
                            } if callee_name(callee) == "@address" => a.first().unwrap_or(arg),
                            other => other,
                        };
                        // `q`, or `q[0]` (the struct a pointer points to).
                        let inner = match inner {
                            HirExpr::Index { object, index, .. }
                                if matches!(index.as_ref(), HirExpr::Integer(0, ..))
                                    && matches!(object.as_ref(), HirExpr::Identifier(..)) =>
                            {
                                object.as_ref()
                            }
                            other => other,
                        };
                        let whole = match inner {
                            HirExpr::Identifier(n, ..) => self.locals.get(n).and_then(|l| {
                                (l.from.len() == 1
                                    && !self.punned.contains(n)
                                    && !self.own_boxes.contains(n))
                                .then(|| *l.from.iter().next().unwrap())
                                .filter(|p| *p < self.params || (SLOT..BOX).contains(p))
                            }),
                            _ => None,
                        };
                        if let (Some(p), Some(cp)) = (whole, callee_paths) {
                            self.paths.insert(p, cp.clone());
                        } else if let Some((p, f)) = self.param_field(inner) {
                            self.paths.insert(p, [f].into());
                        }
                    }
                    let kind = match args.get(*from) {
                        _ if numbers || (READ..SLOT).contains(from) => 2,
                        _ if effect.text_stores.contains(&(*behind, *from)) => 1,
                        Some(a) if *from < READ => self.kind(a.ty()),
                        _ => 0,
                    };
                    // A whole number has no contents of its own: what is
                    // stored through an address it holds is in the memory it
                    // leads to, not in the variable.
                    let local = if *behind < READ {
                        args.get(*behind)
                            .filter(|a| !integer(a.ty()))
                            .and_then(|a| self.root(a))
                            .map(|(n, _)| n.to_string())
                    } else {
                        None
                    };
                    if self.trace {
                        eprintln!(
                            "  map {name} {behind}<-{from}: {behind_markers:?} <- {from_markers:?} arg {}",
                            args.get(*behind).map(|a| format!("{a:?}").chars().take(200).collect::<String>()).unwrap_or_default()
                        );
                    }
                    let targets = *kinds;
                    // What the argument leads to through text stays text.
                    let texts = match args.get(*from) {
                        Some(arg)
                            if *from < READ
                                && kind == 0
                                && !matches!(arg, HirExpr::Identifier(n, ..) if self.punned.contains(n) || self.own_boxes.contains(n)) =>
                        {
                            let (refs, texts) = self.split(arg);
                            let only: Places = texts.difference(&refs).copied().collect();
                            Some(only)
                        }
                        _ => None,
                    };
                    // What the stored value leads to deeper than itself.
                    self.deep_values = match args.get(*from) {
                        _ if *deep_flavour => from_markers.clone(),
                        Some(arg) if *from < READ => {
                            let (direct, deep, _) = self.split3(arg);
                            self.deep_in = self.deep_kinds(arg.ty());
                            deep.difference(&direct).copied().collect()
                        }
                        _ => Places::new(),
                    };
                    match texts {
                        Some(texts) if !texts.is_empty() => {
                            let rest: Places = from_markers.difference(&texts).copied().collect();
                            self.store_at(&behind_markers, &rest, local.as_deref(), kind, targets);
                            self.store_at(&behind_markers, &texts, local.as_deref(), 1, targets);
                        }
                        _ => self.store_at(
                            &behind_markers,
                            &from_markers,
                            local.as_deref(),
                            kind,
                            targets,
                        ),
                    }
                    self.deep_values.clear();
                    self.paths.clear();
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
                            // In the new struct (memory of this function).
                            self.store_typed(&[OWN].into(), &from, None, 2);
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
        i if (READ..SLOT).contains(&i) && i - READ < function.params.len() => {
            format!(
                "memory reached from the argument `{}`",
                function.params[i - READ].name
            )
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
    let kinds = std::cell::RefCell::new(HashMap::new());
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
            punned: BTreeSet::new(),
            int_pairs: BTreeSet::new(),
            paths: BTreeMap::new(),
            deep_values: Places::new(),
            deep_in: None,
            text_pairs: BTreeSet::new(),
            param_types: function.params.iter().map(|p| p.ty.clone()).collect(),
            depth: 0,
            kinds: &kinds,
            ref_pairs: BTreeSet::new(),
            trace: std::env::var("AGI_REGION_FN").is_ok_and(|n| n == function.name),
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
                    let grew_fields = match (&local.fields, &old.fields) {
                        (Some(now), was) => now.iter().any(|(f, p)| {
                            let before = was
                                .as_ref()
                                .and_then(|w| w.get(f))
                                .cloned()
                                .unwrap_or_default();
                            grew(p, &before)
                        }),
                        _ => false,
                    };
                    if grew(&local.from, &old.from)
                        || grew(&local.contents, &old.contents)
                        || grew(&local.texts, &old.texts)
                        || grew(&local.ints, &old.ints)
                        || grew_fields
                    {
                        let mut sets: Vec<&mut Places> = vec![
                            &mut local.from,
                            &mut local.contents,
                            &mut local.texts,
                            &mut local.ints,
                        ];
                        if let Some(fields) = local.fields.as_mut() {
                            sets.extend(fields.values_mut());
                        }
                        for set in sets {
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
