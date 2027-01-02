//! Ownership and borrowing of resources (AGMEM-016I-01 to 06).
//!
//! A variable of type `handle<T>` owns the resource its handle names. Giving
//! it to another variable, to a parameter of type `handle<T>`, to a field, an
//! element or a list, returning it or yielding it moves it; afterwards the old
//! variable cannot be used until it gets a new value. `gpu_tensor_release`
//! ends the resource. Nothing is copied: a move passes the same number on.
//!
//! Borrows (016I-04/05): `&handle<T>` reads the resource, `&mut handle<T>`
//! may also change it; neither may move or release it. Parameters and local
//! variables can be borrows. Reading a handle out of a list or field gives a
//! borrow too (the container keeps ownership), so taking ownership out of a
//! container is refused. Any number of shared borrows may be in use at once;
//! a mutable borrow excludes every other use of the owner while it is used.
//! A conflicting use of the owner ends the earlier borrows, and using an
//! ended borrow afterwards is an error, so a borrow never outlives its owner
//! (016I-06): moving or releasing the owner, replacing the container, or
//! changing it while a shared borrow is still used later. Borrows are not
//! stored in memory or returned, except a borrow that comes from a parameter
//! returned as a borrow (its lifetime is the caller's).
//!
//! The check follows the code as it runs, per function: branches, `match`,
//! loops (until the states stop changing), `break`/`continue`, early returns,
//! `throw`, `try`/`catch`/`finally`, inner functions and generators. An inner
//! function bound to a variable is a borrow of what it captures; one that
//! goes anywhere else (into a call, a list, a task) keeps what it captures
//! for the rest of the function, which may no longer move or release it.
//!
//! Not checked here: leaks (016I-09), threads and async GPU work (016I-10,
//! 13), and containers holding copies of a handle (016I-12).

use super::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Owned,
    /// Captured by an inner function: it may be read and changed there, not
    /// moved or released.
    Captured,
    Moved,
    Released,
    MaybeMoved,
    MaybeReleased,
    /// Holds no resource: a failed `gpu_tensor_new` (checked with `h <= 0`),
    /// or a number written as a handle, which the check cannot follow.
    Empty,
}

fn join_state(a: State, b: State) -> State {
    use State::*;
    let gone = |x: State| matches!(x, Moved | Released | Empty);
    match (a, b) {
        _ if a == b => a,
        (Captured, other) | (other, Captured) => other,
        // No path owns it any more: moved, released or never had one.
        _ if gone(a) && gone(b) => {
            if a == Released || b == Released {
                Released
            } else if a == Moved || b == Moved {
                Moved
            } else {
                Empty
            }
        }
        (Empty, other) | (other, Empty) => other,
        (Released | MaybeReleased, _) | (_, Released | MaybeReleased) => MaybeReleased,
        (Moved | MaybeMoved, _) | (_, Moved | MaybeMoved) => MaybeMoved,
        _ => a,
    }
}

/// What a type name stands for, for this check.
#[derive(Clone, Debug, PartialEq, Default)]
pub(super) enum Kind {
    /// `handle<T>`: an owner.
    Handle,
    /// `&handle<T>`
    Shared,
    /// `&mut handle<T>`
    Mut,
    /// A list of handles.
    List,
    Struct(String),
    #[default]
    Other,
}

/// A borrow variable.
#[derive(Clone, Debug, PartialEq)]
struct Borrow {
    /// The owners (or containers) it borrows from.
    owners: BTreeSet<String>,
    mutable: bool,
    /// Declared `&handle<T>`: the resource may not be changed through it.
    shared_only: bool,
    /// Every owner is a parameter or in a parameter's memory.
    from_param: bool,
    /// Why it can no longer be used.
    ended: Option<&'static str>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Flow {
    owners: BTreeMap<String, State>,
    borrows: BTreeMap<String, Borrow>,
    /// Local containers: lists of handles and structs.
    kinds: BTreeMap<String, Kind>,
    /// Owners captured by an inner function that may still run.
    pinned: BTreeSet<String>,
    /// Local containers that hold borrows (a kernel's tensor list), and
    /// whether every one of them comes from a parameter.
    lending: BTreeMap<String, bool>,
    /// `let s = gpu_tensor_release(h)`: the status variable and the owner
    /// whose release it reports (016I-08C).
    attempts: BTreeMap<String, String>,
}

fn join(a: Option<Flow>, b: Option<Flow>) -> Option<Flow> {
    match (a, b) {
        (None, b) => b,
        (a, None) => a,
        (Some(mut a), Some(b)) => {
            a.owners.retain(|n, _| b.owners.contains_key(n));
            for (n, s) in a.owners.iter_mut() {
                *s = join_state(*s, b.owners[n]);
            }
            a.borrows.retain(|n, _| b.borrows.contains_key(n));
            for (n, x) in a.borrows.iter_mut() {
                let y = &b.borrows[n];
                x.owners.extend(y.owners.iter().cloned());
                x.mutable |= y.mutable;
                x.shared_only &= y.shared_only;
                x.from_param &= y.from_param;
                x.ended = x.ended.or(y.ended);
            }
            a.kinds.retain(|n, _| b.kinds.contains_key(n));
            a.pinned.extend(b.pinned);
            for (n, p) in b.lending {
                let e = a.lending.entry(n).or_insert(true);
                *e &= p;
            }
            a.attempts.retain(|n, o| b.attempts.get(n) == Some(o));
            Some(a)
        }
    }
}

/// Keeps what was declared outside a block.
fn within(inner: Flow, outer: &Flow) -> Flow {
    let mut f = inner;
    f.owners.retain(|n, _| outer.owners.contains_key(n));
    f.borrows.retain(|n, _| outer.borrows.contains_key(n));
    f.kinds.retain(|n, _| outer.kinds.contains_key(n));
    f.lending.retain(|n, _| outer.kinds.contains_key(n));
    for (n, s) in &outer.owners {
        // An outer owner shadowed inside the block comes back as it was.
        f.owners.entry(n.clone()).or_insert(*s);
    }
    f
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Usage {
    /// The value is only read: the owner keeps the resource.
    Read,
    /// The resource's contents are changed.
    Change,
    /// Lent for a call: `&handle<T>` and `&mut handle<T>` parameters.
    Lend,
    LendMut,
    /// Ownership goes elsewhere.
    Move,
    /// The resource ends.
    Release,
}

/// What a function does with its parameters, and what it returns.
#[derive(Default, Clone)]
pub(super) struct Signature {
    pub params: Vec<(String, Kind)>,
    pub returns: Kind,
    /// Builtins: which arguments it changes.
    pub changes: Vec<usize>,
}

/// Calls that end the resource of their first argument.
const RELEASES: &[&str] = &["gpu_tensor_release"];

/// Calls that keep their arguments after the first (the list) in memory.
const STORES: &[&str] = &["append", "push", "list_push", "insert"];

/// Builtins that change the contents of the tensors at these places.
pub(super) fn builtin_changes(name: &str) -> Vec<usize> {
    match name {
        "gpu_tensor_write"
        | "gpu_tensor_fill"
        | "gpu_tensor_write_strided"
        | "gpu_tensor_matmul"
        | "gpu_tensor_axpy" => vec![0],
        "gpu_tensor_adamw" => vec![0, 2, 3],
        _ => Vec::new(),
    }
}

/// What an expression gives, for a `let` or an assignment.
enum Val {
    /// An owner variable.
    Owner(String),
    /// A borrow variable.
    BorrowVar(String),
    /// A new owned handle (from a call).
    Fresh,
    /// A borrow that is not in a variable: an element or field of a
    /// container, or a call that returns a borrow.
    Lent(Borrow),
    Other,
}

struct Loop {
    breaks: Option<Flow>,
    continues: Option<Flow>,
    /// Owners declared before the loop.
    outside: BTreeSet<String>,
}

struct Checker<'a> {
    signatures: &'a HashMap<String, Signature>,
    classify: &'a dyn Fn(&str) -> Kind,
    fields: &'a HashMap<(String, String), Kind>,
    globals: &'a HashMap<String, Kind>,
    errors: Vec<Diagnostic>,
    seen: BTreeSet<(usize, usize, &'static str)>,
    loops: Vec<Loop>,
    tries: Vec<Option<Flow>>,
    returns: Kind,
    /// Parameters of the function being checked.
    params: BTreeSet<String>,
    /// Inside an inner function: its captured owners are not its own.
    depth: usize,
}

pub(super) fn check(
    program: &Program,
    signatures: &HashMap<String, Signature>,
    classify: &dyn Fn(&str) -> Kind,
) -> Vec<Diagnostic> {
    let mut fields = HashMap::new();
    for s in &program.structs {
        for f in &s.fields {
            fields.insert((s.name.clone(), f.name.clone()), classify(&f.ty.name));
        }
    }
    let mut globals = HashMap::new();
    for g in &program.globals {
        if let Stmt::Let {
            name, ty: Some(ty), ..
        } = g
        {
            globals.insert(name.clone(), classify(&ty.name));
        }
    }
    let mut checker = Checker {
        signatures,
        classify,
        fields: &fields,
        globals: &globals,
        errors: Vec::new(),
        seen: BTreeSet::new(),
        loops: Vec::new(),
        tries: Vec::new(),
        returns: Kind::Other,
        params: BTreeSet::new(),
        depth: 0,
    };
    for function in &program.functions {
        let function = super::ownership_names::unique(function);
        checker.function(&function, Flow::default());
    }
    checker.errors
}

/// A number written as a handle: `0`, `7`, `-1`.
fn is_number(e: &Expr) -> bool {
    match e {
        Expr::Integer(..) => true,
        Expr::Unary { operand, .. } => is_number(operand),
        _ => false,
    }
}

fn stmt_span(s: &Stmt) -> Span {
    match s {
        Stmt::Let { span, .. }
        | Stmt::Assign { span, .. }
        | Stmt::Return { span, .. }
        | Stmt::Break { span }
        | Stmt::Continue { span }
        | Stmt::If { span, .. }
        | Stmt::Match { span, .. }
        | Stmt::While { span, .. }
        | Stmt::ForIn { span, .. }
        | Stmt::Try { span, .. } => *span,
        Stmt::Expr(e) => e.span(),
    }
}

fn root(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Identifier(name, _) => Some(name),
        Expr::MemberAccess { object, .. } | Expr::Index { object, .. } => root(object),
        _ => None,
    }
}

impl Checker<'_> {
    fn error(&mut self, code: &'static str, message: String, span: Span) {
        if self.seen.insert((span.start, span.end, code)) {
            let message = super::ownership_names::plain(&message);
            self.errors.push(Diagnostic::error(code, message, span));
        }
    }

    fn function(&mut self, function: &Function, mut flow: Flow) {
        let returns = std::mem::replace(
            &mut self.returns,
            function
                .return_type
                .as_ref()
                .map_or(Kind::Other, |t| (self.classify)(&t.name)),
        );
        let mut params = BTreeSet::new();
        for param in &function.params {
            let name = &param.name;
            flow.owners.remove(name);
            flow.borrows.remove(name);
            flow.kinds.remove(name);
            params.insert(name.clone());
            let kind = param
                .ty
                .as_ref()
                .map_or(Kind::Other, |t| (self.classify)(&t.name));
            match kind {
                Kind::Handle => {
                    flow.owners.insert(name.clone(), State::Owned);
                }
                Kind::Shared | Kind::Mut => {
                    let b = Borrow {
                        owners: BTreeSet::from([name.clone()]),
                        mutable: kind == Kind::Mut,
                        shared_only: kind == Kind::Shared,
                        from_param: true,
                        ended: None,
                    };
                    flow.borrows.insert(name.clone(), b);
                }
                Kind::List | Kind::Struct(_) => {
                    flow.kinds.insert(name.clone(), kind);
                }
                Kind::Other => {}
            }
        }
        let outer_params = std::mem::replace(&mut self.params, params);
        let loops = std::mem::take(&mut self.loops);
        let tries = std::mem::take(&mut self.tries);
        let end = self.block(&function.body, Some(flow));
        if let Some(end) = end {
            let all: Vec<String> = end.owners.keys().cloned().collect();
            let at = function.body.last().map_or(function.span, stmt_span);
            self.leaks(&end, &all, at, "at the end of the function");
        }
        self.loops = loops;
        self.tries = tries;
        self.params = outer_params;
        self.returns = returns;
    }

    /// The kind of value an expression gives.
    fn kind(&self, expr: &Expr, flow: &Flow) -> Kind {
        match expr {
            Expr::Identifier(name, _) => {
                if flow.owners.contains_key(name) {
                    Kind::Handle
                } else if let Some(b) = flow.borrows.get(name) {
                    if b.mutable {
                        Kind::Mut
                    } else {
                        Kind::Shared
                    }
                } else if let Some(k) = flow.kinds.get(name) {
                    k.clone()
                } else {
                    self.globals.get(name).cloned().unwrap_or(Kind::Other)
                }
            }
            Expr::MemberAccess { object, member, .. } => match self.kind(object, flow) {
                Kind::Struct(s) => self
                    .fields
                    .get(&(s, member.clone()))
                    .cloned()
                    .unwrap_or(Kind::Other),
                _ => Kind::Other,
            },
            Expr::Index { object, .. } => match self.kind(object, flow) {
                Kind::List => Kind::Shared,
                _ => Kind::Other,
            },
            Expr::Call { callee, .. } => match callee.as_ref() {
                Expr::Identifier(name, _) => self
                    .signatures
                    .get(name)
                    .map_or(Kind::Other, |s| s.returns.clone()),
                _ => Kind::Other,
            },
            _ => Kind::Other,
        }
    }

    /// Whether the handle an element or field gives lives in a container:
    /// the container's root variable, and whether that is a parameter.
    fn container_borrow(&self, expr: &Expr, flow: &Flow) -> Option<Borrow> {
        let from_container = match expr {
            Expr::MemberAccess { .. } => {
                matches!(
                    self.kind(expr, flow),
                    Kind::Handle | Kind::Shared | Kind::Mut
                )
            }
            Expr::Index { object, .. } => self.kind(object, flow) == Kind::List,
            _ => false,
        };
        if !from_container {
            return None;
        }
        let r = root(expr)?.to_string();
        let global = !flow.kinds.contains_key(&r)
            && !self.params.contains(&r)
            && self.globals.contains_key(&r);
        Some(Borrow {
            from_param: self.params.contains(&r) || global,
            owners: BTreeSet::from([r]),
            mutable: true,
            shared_only: false,
            ended: None,
        })
    }

    /// Evaluates an expression whose value is kept (a `let`, an assignment,
    /// a return): what it gives, after the uses inside it.
    fn value(&mut self, expr: &Expr, flow: &mut Flow, how: Usage) -> Val {
        match expr {
            Expr::Identifier(name, span) if flow.owners.contains_key(name) => {
                self.use_var(name, *span, flow, how);
                Val::Owner(name.clone())
            }
            Expr::Identifier(name, span) if flow.borrows.contains_key(name) => {
                self.use_var(name, *span, flow, Usage::Read);
                Val::BorrowVar(name.clone())
            }
            Expr::MemberAccess { .. } | Expr::Index { .. } => {
                let lent = self.container_borrow(expr, flow);
                self.expr(expr, flow, Usage::Read);
                match lent {
                    Some(b) => Val::Lent(b),
                    None => Val::Other,
                }
            }
            Expr::Call { callee, args, .. } => {
                let kind = self.kind(expr, flow);
                let lent_from = self.lent_from(args, flow);
                self.call(callee, args, flow);
                match kind {
                    Kind::Handle => Val::Fresh,
                    Kind::Shared | Kind::Mut => Val::Lent(Borrow {
                        from_param: lent_from.iter().all(|o| self.is_param_rooted(o, flow)),
                        owners: lent_from,
                        mutable: kind == Kind::Mut,
                        shared_only: kind == Kind::Shared,
                        ended: None,
                    }),
                    _ => Val::Other,
                }
            }
            other => {
                self.expr(other, flow, how);
                Val::Other
            }
        }
    }

    /// What a call that returns a borrow may borrow from: its container,
    /// borrow and owner arguments.
    fn lent_from(&self, args: &[Expr], flow: &Flow) -> BTreeSet<String> {
        let mut owners = BTreeSet::new();
        for arg in args {
            let arg = match arg {
                Expr::Named(_, v, _) => v.as_ref(),
                a => a,
            };
            match root(arg) {
                Some(r) if flow.owners.contains_key(r) || flow.kinds.contains_key(r) => {
                    owners.insert(r.to_string());
                }
                Some(r) if flow.borrows.contains_key(r) => {
                    owners.extend(flow.borrows[r].owners.iter().cloned());
                }
                Some(r) if self.globals.contains_key(r) => {
                    owners.insert(r.to_string());
                }
                _ => {}
            }
        }
        owners
    }

    fn is_param_rooted(&self, owner: &str, flow: &Flow) -> bool {
        self.params.contains(owner)
            || (self.globals.contains_key(owner)
                && !flow.owners.contains_key(owner)
                && !flow.kinds.contains_key(owner))
    }

    fn block(&mut self, body: &[Stmt], flow: Option<Flow>) -> Option<Flow> {
        let outer = flow.clone();
        let mut flow = flow;
        for stmt in body {
            let Some(current) = flow else {
                break;
            };
            flow = self.stmt(stmt, current);
            if let (Some(acc), Some(now)) = (self.tries.last_mut(), flow.as_ref()) {
                *acc = join(acc.take(), Some(now.clone()));
            }
        }
        let outer = outer?;
        flow.map(|inner| {
            let local: Vec<String> = inner
                .owners
                .keys()
                .filter(|n| !outer.owners.contains_key(*n))
                .cloned()
                .collect();
            if let Some(last) = body.last() {
                self.leaks(&inner, &local, stmt_span(last), "when its block ends");
            }
            within(inner, &outer)
        })
    }

    /// Owners that still hold their resource where they stop existing
    /// (016I-09A).
    fn leaks(&mut self, flow: &Flow, names: &[String], span: Span, when: &str) {
        for name in names {
            let Some(state) = flow.owners.get(name) else {
                continue;
            };
            let sure = match state {
                State::Owned => true,
                State::MaybeMoved | State::MaybeReleased => false,
                _ => continue,
            };
            let how = if sure {
                "still owns"
            } else {
                "may still own (on some paths)"
            };
            self.error(
                "E2414",
                format!("`{name}` {how} its resource {when}; release it, move it or return it"),
                span,
            );
        }
    }

    /// What a condition tells about handles on the path where it is `truth`
    /// (016I-08C, 016I-09A): `h <= 0` after `gpu_tensor_new` means no
    /// resource; `s != 0` after `let s = gpu_tensor_release(h)` means the
    /// release failed, so `h` still owns it.
    fn refine(&self, cond: &Expr, flow: &mut Flow, truth: bool) {
        match cond {
            Expr::Unary {
                op: agilang_ast::UnaryOp::Not,
                operand,
                ..
            } => self.refine(operand, flow, !truth),
            Expr::Binary {
                left,
                op: BinaryOp::And,
                right,
                ..
            } if truth => {
                self.refine(left, flow, true);
                self.refine(right, flow, true);
            }
            Expr::Binary {
                left,
                op: BinaryOp::Or,
                right,
                ..
            } if !truth => {
                self.refine(left, flow, false);
                self.refine(right, flow, false);
            }
            Expr::Binary {
                left, op, right, ..
            } => {
                let zero = |e: &Expr| matches!(e, Expr::Integer(0, _));
                let (subject, op) = if zero(right) {
                    (left.as_ref(), *op)
                } else if zero(left) {
                    let flipped = match op {
                        BinaryOp::Less => BinaryOp::Greater,
                        BinaryOp::Greater => BinaryOp::Less,
                        BinaryOp::LessEqual => BinaryOp::GreaterEqual,
                        BinaryOp::GreaterEqual => BinaryOp::LessEqual,
                        other => *other,
                    };
                    (right.as_ref(), flipped)
                } else {
                    return;
                };
                match subject {
                    // A handle compared with 0.
                    Expr::Identifier(h, _) if flow.owners.get(h) == Some(&State::Owned) => {
                        let empty = matches!(
                            (op, truth),
                            (BinaryOp::LessEqual, true)
                                | (BinaryOp::Less, true)
                                | (BinaryOp::Equal, true)
                                | (BinaryOp::Greater, false)
                                | (BinaryOp::NotEqual, false)
                        );
                        if empty {
                            flow.owners.insert(h.clone(), State::Empty);
                        }
                    }
                    // A release's status compared with 0.
                    Expr::Identifier(st, _) if flow.attempts.contains_key(st) => {
                        let owner = flow.attempts[st].clone();
                        self.release_outcome(&owner, op, truth, flow);
                    }
                    Expr::Call { callee, args, .. } if matches!(callee.as_ref(), Expr::Identifier(n, _) if RELEASES.contains(&n.as_str())) => {
                        if let Some(Expr::Identifier(owner, _)) = args.first() {
                            if flow.owners.contains_key(owner) {
                                let owner = owner.clone();
                                self.release_outcome(&owner, op, truth, flow);
                            }
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn release_outcome(&self, owner: &str, op: BinaryOp, truth: bool, flow: &mut Flow) {
        let failed = matches!(
            (op, truth),
            (BinaryOp::NotEqual, true) | (BinaryOp::Equal, false)
        );
        let done = matches!(
            (op, truth),
            (BinaryOp::NotEqual, false) | (BinaryOp::Equal, true)
        );
        if failed {
            // Still owned: it may be released again or kept.
            flow.owners.insert(owner.to_string(), State::Owned);
        } else if done {
            flow.owners.insert(owner.to_string(), State::Released);
        }
    }

    /// Gives a variable an owned handle.
    fn take_ownership(&mut self, val: Val, span: Span, what: &str) {
        match val {
            Val::BorrowVar(name) => self.error(
                "E2410",
                format!("{what} takes ownership through the borrow `{name}`; a borrow cannot give the resource away"),
                span,
            ),
            Val::Lent(b) => {
                let from: Vec<_> = b.owners.iter().cloned().collect();
                self.error(
                    "E2410",
                    format!(
                        "{what} would make a second owner of a handle that `{}` keeps; borrow it (`&handle<T>`) or release it where it is",
                        from.join("`, `")
                    ),
                    span,
                )
            }
            _ => {}
        }
    }

    fn lend_to(
        &mut self,
        name: &str,
        val: Val,
        mutable: bool,
        shared_only: bool,
        span: Span,
        flow: &mut Flow,
    ) {
        let borrow = match val {
            Val::Owner(owner) => {
                // Lending ends the borrows it conflicts with.
                let how = if mutable { Usage::LendMut } else { Usage::Lend };
                self.end_borrows(&owner, how, flow, Some(name));
                Some(Borrow {
                    from_param: false,
                    owners: BTreeSet::from([owner]),
                    mutable,
                    shared_only,
                    ended: None,
                })
            }
            Val::BorrowVar(other) => {
                let mut b = flow.borrows[&other].clone();
                if mutable && !b.mutable {
                    self.error(
                        "E2408",
                        format!("`{name}` borrows to change, but `{other}` only reads"),
                        span,
                    );
                }
                b.mutable = mutable && b.mutable;
                b.shared_only |= shared_only;
                Some(b)
            }
            Val::Lent(mut b) => {
                if mutable && !b.mutable {
                    self.error(
                        "E2408",
                        format!("`{name}` borrows to change from a borrow that only reads"),
                        span,
                    );
                }
                b.mutable = mutable && b.mutable;
                b.shared_only |= shared_only;
                Some(b)
            }
            Val::Fresh => {
                self.error(
                    "E2412",
                    format!("`{name}` borrows a new handle that nobody owns; keep it in a `handle<T>` variable"),
                    span,
                );
                None
            }
            Val::Other => None,
        };
        flow.owners.remove(name);
        flow.kinds.remove(name);
        match borrow {
            Some(b) => {
                flow.borrows.insert(name.to_string(), b);
            }
            None => {
                flow.borrows.remove(name);
            }
        }
    }

    fn stmt(&mut self, stmt: &Stmt, mut flow: Flow) -> Option<Flow> {
        match stmt {
            Stmt::Let {
                name,
                ty,
                value,
                span,
                ..
            } => {
                let declared = ty.as_ref().map(|t| (self.classify)(&t.name));
                if let Expr::Lambda(function) = value {
                    // Bound to a variable: it borrows what it captures.
                    self.inner_body(function, &flow);
                    self.forget(name, &mut flow);
                    self.bind_function(name, value, &mut flow);
                    return Some(flow);
                }
                match declared {
                    Some(Kind::Handle) => {
                        let val = self.value(value, &mut flow, Usage::Move);
                        self.take_ownership(val, value.span(), &format!("`{name}`"));
                        self.declare_owner(name, &mut flow);
                        if is_number(value) {
                            flow.owners.insert(name.clone(), State::Empty);
                        }
                    }
                    Some(Kind::Shared) | Some(Kind::Mut) => {
                        let mutable = declared == Some(Kind::Mut);
                        let how = if mutable { Usage::LendMut } else { Usage::Lend };
                        let val = self.value(value, &mut flow, how);
                        self.lend_to(name, val, mutable, !mutable, *span, &mut flow);
                    }
                    Some(kind) => {
                        self.expr(value, &mut flow, Usage::Read);
                        self.forget(name, &mut flow);
                        self.note_attempt(name, value, &mut flow);
                        if matches!(kind, Kind::List | Kind::Struct(_)) {
                            flow.kinds.insert(name.clone(), kind);
                        }
                    }
                    None => {
                        let kind = self.kind(value, &flow);
                        let val = self.value(value, &mut flow, Usage::Move);
                        match val {
                            Val::Owner(_) | Val::Fresh => self.declare_owner(name, &mut flow),
                            Val::BorrowVar(_) | Val::Lent(_) => {
                                let (mutable, shared_only) = match &val {
                                    Val::BorrowVar(v) => {
                                        (flow.borrows[v].mutable, flow.borrows[v].shared_only)
                                    }
                                    Val::Lent(b) => (b.mutable, b.shared_only),
                                    _ => (false, false),
                                };
                                self.lend_to(name, val, mutable, shared_only, *span, &mut flow)
                            }
                            Val::Other => {
                                self.forget(name, &mut flow);
                                self.note_attempt(name, value, &mut flow);
                                if matches!(kind, Kind::List | Kind::Struct(_)) {
                                    flow.kinds.insert(name.clone(), kind);
                                }
                            }
                        }
                    }
                }
                Some(flow)
            }
            Stmt::Assign {
                target,
                value,
                span,
            } => {
                match target {
                    Expr::Identifier(name, nspan) if flow.owners.contains_key(name) => {
                        // 016I-09C: the old resource would be lost.
                        match flow.owners[name] {
                            State::Owned => self.error(
                                "E2415",
                                format!("`{name}` is given a new value while it still owns its resource; release or move it first"),
                                *nspan,
                            ),
                            State::MaybeMoved | State::MaybeReleased => self.error(
                                "E2415",
                                format!("`{name}` is given a new value while it may still own its resource (on some paths); release or move it first on every path"),
                                *nspan,
                            ),
                            _ => {}
                        }
                        let val = self.value(value, &mut flow, Usage::Move);
                        self.take_ownership(val, value.span(), &format!("`{name}`"));
                        self.end_borrows(name, Usage::Move, &mut flow, None);
                        let state = if is_number(value) {
                            State::Empty
                        } else {
                            State::Owned
                        };
                        flow.owners.insert(name.clone(), state);
                    }
                    Expr::Identifier(name, _) if flow.borrows.contains_key(name) => {
                        let b = flow.borrows[name].clone();
                        let how = if b.mutable {
                            Usage::LendMut
                        } else {
                            Usage::Lend
                        };
                        let val = self.value(value, &mut flow, how);
                        self.lend_to(name, val, b.mutable, b.shared_only, *span, &mut flow);
                    }
                    Expr::Identifier(name, _) => {
                        // A new container: what borrowed from the old one ends.
                        self.expr(value, &mut flow, Usage::Read);
                        self.end_borrows(name, Usage::Move, &mut flow, None);
                    }
                    _ => {
                        if !self.lend_into(target, value, &mut flow) {
                            // Stored in memory: the field or element owns it now.
                            self.expr(value, &mut flow, Usage::Move);
                        }
                        self.place(target, &mut flow);
                    }
                }
                Some(flow)
            }
            Stmt::Return { value, span } => {
                if let Some(value) = value {
                    self.return_value(value, &mut flow);
                }
                {
                    let all: Vec<String> = flow.owners.keys().cloned().collect();
                    self.leaks(&flow, &all, *span, "when the function returns here");
                }
                None
            }
            Stmt::Break { span } | Stmt::Continue { span } => {
                let inside: Vec<String> = match self.loops.last() {
                    Some(l) => flow
                        .owners
                        .keys()
                        .filter(|n| !l.outside.contains(*n))
                        .cloned()
                        .collect(),
                    None => Vec::new(),
                };
                self.leaks(&flow, &inside, *span, "when the loop is left here");
                let is_break = matches!(stmt, Stmt::Break { .. });
                if let Some(l) = self.loops.last_mut() {
                    if is_break {
                        l.breaks = join(l.breaks.take(), Some(flow));
                    } else {
                        l.continues = join(l.continues.take(), Some(flow));
                    }
                }
                None
            }
            Stmt::If {
                condition,
                then_body,
                else_body,
                ..
            } => {
                self.expr(condition, &mut flow, Usage::Read);
                let mut yes = flow.clone();
                self.refine(condition, &mut yes, true);
                let mut no = flow;
                self.refine(condition, &mut no, false);
                let then_flow = self.block(then_body, Some(yes));
                let else_flow = self.block(else_body, Some(no));
                join(then_flow, else_flow)
            }
            Stmt::Match { subject, arms, .. } => {
                self.expr(subject, &mut flow, Usage::Read);
                let total = arms.iter().any(|a| {
                    a.guard.is_none() && matches!(a.pattern, MatchPattern::Wildcard { .. })
                });
                let mut after = if total { None } else { Some(flow.clone()) };
                for arm in arms {
                    let mut arm_flow = flow.clone();
                    if let MatchPattern::Data { names, .. } = &arm.pattern {
                        for n in names {
                            self.forget(n, &mut arm_flow);
                        }
                    }
                    if let Some(guard) = &arm.guard {
                        self.expr(guard, &mut arm_flow, Usage::Read);
                    }
                    let end = self.block(&arm.body, Some(arm_flow));
                    after = join(after, end.map(|e| within(e, &flow)));
                }
                after
            }
            Stmt::While {
                condition, body, ..
            } => {
                let forever = matches!(condition, Expr::Bool(true, _));
                self.repeat(
                    flow,
                    forever,
                    |this, flow| this.expr(condition, flow, Usage::Read),
                    Some(condition),
                    body,
                    &[],
                )
            }
            Stmt::ForIn {
                key_name,
                value_name,
                iterable,
                body,
                ..
            } => {
                self.expr(iterable, &mut flow, Usage::Read);
                let mut names = vec![key_name.clone()];
                names.extend(value_name.clone());
                self.repeat(flow, false, |_, _| {}, None, body, &names)
            }
            Stmt::Expr(expr) => {
                self.expr(expr, &mut flow, Usage::Read);
                let throws = matches!(expr, Expr::Call { callee, .. }
                    if matches!(callee.as_ref(), Expr::Identifier(n, _) if n == "throw"));
                if throws {
                    if self.tries.is_empty() {
                        let all: Vec<String> = flow.owners.keys().cloned().collect();
                        self.leaks(&flow, &all, expr.span(), "if this error is thrown");
                    }
                    if let Some(acc) = self.tries.last_mut() {
                        *acc = join(acc.take(), Some(flow));
                    }
                    return None;
                }
                Some(flow)
            }
            Stmt::Try {
                body,
                catch,
                finally,
                ..
            } => {
                self.tries.push(Some(flow.clone()));
                let body_end = self.block(body, Some(flow.clone()));
                let raised = self.tries.pop().flatten().map(|r| within(r, &flow));
                let mut after = body_end.clone();
                if let Some((name, lines)) = catch {
                    let entry = raised.clone().map(|mut f| {
                        if let Some(n) = name {
                            self.forget(n, &mut f);
                        }
                        f
                    });
                    let caught = self.block(lines, entry);
                    after = join(after, caught);
                }
                if finally.is_empty() {
                    return after;
                }
                match after {
                    Some(after) => self.block(finally, Some(after)),
                    None => {
                        self.block(finally, raised.or(body_end));
                        None
                    }
                }
            }
        }
    }

    fn declare_owner(&mut self, name: &str, flow: &mut Flow) {
        self.forget(name, flow);
        flow.owners.insert(name.to_string(), State::Owned);
    }

    /// A name declared anew: what it was no longer counts, and borrows of it
    /// end.
    fn forget(&mut self, name: &str, flow: &mut Flow) {
        if flow.owners.contains_key(name) || flow.kinds.contains_key(name) {
            self.end_borrows(name, Usage::Move, flow, None);
        }
        flow.owners.remove(name);
        flow.borrows.remove(name);
        flow.kinds.remove(name);
        flow.pinned.remove(name);
        flow.lending.remove(name);
        flow.attempts.remove(name);
        flow.attempts.retain(|_, o| o != name);
    }

    /// `let s = gpu_tensor_release(h)`: `s` tells whether `h` was released.
    fn note_attempt(&mut self, name: &str, value: &Expr, flow: &mut Flow) {
        if let Expr::Call { callee, args, .. } = value {
            if matches!(callee.as_ref(), Expr::Identifier(n, _) if RELEASES.contains(&n.as_str())) {
                if let Some(Expr::Identifier(owner, _)) = args.first() {
                    if flow.owners.contains_key(owner) {
                        flow.attempts.insert(name.to_string(), owner.clone());
                    }
                }
            }
        }
    }

    /// A borrow kept in a local container (the tensors of one kernel call):
    /// allowed, and the container then borrows too. False if the value is
    /// not a borrow variable or the container is not local.
    fn lend_into(&mut self, target: &Expr, value: &Expr, flow: &mut Flow) -> bool {
        let Expr::Identifier(name, span) = value else {
            return false;
        };
        let Some(b) = flow.borrows.get(name).cloned() else {
            return false;
        };
        let Some(r) = root(target).map(str::to_string) else {
            return false;
        };
        if !flow.kinds.contains_key(&r) || self.params.contains(&r) {
            return false;
        }
        self.use_borrow(name, &b, *span, Usage::Read);
        let e = flow.lending.entry(r).or_insert(true);
        *e &= b.from_param;
        true
    }

    fn return_value(&mut self, value: &Expr, flow: &mut Flow) {
        if let Expr::Identifier(n, _) = value {
            if flow.lending.get(n) == Some(&false) {
                self.error(
                    "E2409",
                    format!("returns `{n}`, which holds borrows of handles this function owns; they would outlive their owners"),
                    value.span(),
                );
            }
        }
        let returns_borrow = matches!(self.returns, Kind::Shared | Kind::Mut);
        let val = self.value(value, flow, Usage::Move);
        let span = value.span();
        let borrow = match &val {
            Val::BorrowVar(n) => Some(flow.borrows[n].clone()),
            Val::Lent(b) => Some(b.clone()),
            _ => None,
        };
        match (returns_borrow, borrow) {
            (true, Some(b)) => {
                if !b.from_param {
                    self.error(
                        "E2409",
                        "returns a borrow of something this function owns; it would outlive its owner".to_string(),
                        span,
                    );
                }
            }
            (true, None) => {
                if matches!(val, Val::Owner(_) | Val::Fresh) {
                    self.error(
                        "E2409",
                        "returns a borrow of a handle this function owns; it would outlive its owner"
                            .to_string(),
                        span,
                    );
                }
            }
            (false, Some(_)) if self.returns == Kind::Handle => {
                self.take_ownership(val, span, "the result");
            }
            _ => {}
        }
    }

    /// A loop: the body runs from the join of the entry and the end of every
    /// iteration until nothing changes.
    fn repeat(
        &mut self,
        entry: Flow,
        forever: bool,
        mut head_check: impl FnMut(&mut Self, &mut Flow),
        condition: Option<&Expr>,
        body: &[Stmt],
        names: &[String],
    ) -> Option<Flow> {
        let mut head = entry.clone();
        let mut breaks = None;
        // The states only move up a finite lattice (016I-07D): every join
        // keeps or raises each variable's state, borrow owner sets and flags
        // only grow, and variables are only dropped. So the head stops
        // changing after at most a few passes per variable; the count below
        // is a guard, not a limit the analysis relies on.
        let mut passes = 0usize;
        loop {
            passes += 1;
            if passes > 100_000 {
                self.error(
                    "E2499",
                    "internal error: the ownership check did not settle on this loop".to_string(),
                    body.first().map_or(Span::default(), stmt_span),
                );
                break;
            }
            let mut start = head.clone();
            head_check(self, &mut start);
            let mut inside = start.clone();
            if let Some(c) = condition {
                self.refine(c, &mut inside, true);
            }
            for n in names {
                self.forget(n, &mut inside);
            }
            self.loops.push(Loop {
                breaks: None,
                continues: None,
                outside: entry.owners.keys().cloned().collect(),
            });
            let end = self.block(body, Some(inside));
            let l = self.loops.pop().expect("loop");
            breaks = l.breaks;
            let back = join(end, l.continues).map(|f| within(f, &entry));
            let next = join(Some(head.clone()), back).expect("head");
            if next == head {
                head = start;
                break;
            }
            head = next;
        }
        let breaks = breaks.map(|f| within(f, &entry));
        if forever {
            breaks
        } else {
            if let Some(c) = condition {
                self.refine(c, &mut head, false);
            }
            join(Some(head), breaks)
        }
    }

    fn place(&mut self, target: &Expr, flow: &mut Flow) {
        match target {
            Expr::MemberAccess { object, .. } => self.place(object, flow),
            Expr::Index { object, index, .. } => {
                self.place(object, flow);
                self.expr(index, flow, Usage::Read);
            }
            Expr::Identifier(..) => {}
            other => self.expr(other, flow, Usage::Read),
        }
    }

    fn expr(&mut self, expr: &Expr, flow: &mut Flow, how: Usage) {
        match expr {
            Expr::Identifier(name, span) => self.use_var(name, *span, flow, how),
            Expr::Named(_, value, _) => self.expr(value, flow, how),
            Expr::Lambda(function) => self.escaping_function(function, flow),
            Expr::Integer(..) | Expr::Float(..) | Expr::String(..) | Expr::Bool(..) => {}
            Expr::ListLiteral(items, _) => {
                for item in items {
                    self.expr(item, flow, Usage::Move);
                }
            }
            Expr::ObjectLiteral(fields, _) => {
                for (_, value) in fields {
                    self.expr(value, flow, Usage::Move);
                }
            }
            Expr::MemberAccess { object, .. } => self.expr(object, flow, Usage::Read),
            Expr::Index { object, index, .. } => {
                self.expr(object, flow, Usage::Read);
                self.expr(index, flow, Usage::Read);
            }
            Expr::Unary { operand, .. } => self.expr(operand, flow, Usage::Read),
            Expr::Binary {
                left, op, right, ..
            } => {
                self.expr(left, flow, Usage::Read);
                if matches!(op, BinaryOp::And | BinaryOp::Or) {
                    let mut maybe = flow.clone();
                    self.expr(right, &mut maybe, Usage::Read);
                    *flow = join(Some(flow.clone()), Some(maybe)).expect("flow");
                } else {
                    self.expr(right, flow, Usage::Read);
                }
            }
            Expr::Call { callee, args, .. } => self.call(callee, args, flow),
        }
    }

    /// The owner an argument names, directly or through a borrow.
    fn owners_of(&self, arg: &Expr, flow: &Flow) -> BTreeSet<String> {
        let arg = match arg {
            Expr::Named(_, v, _) => v.as_ref(),
            a => a,
        };
        match arg {
            Expr::Identifier(n, _) if flow.owners.contains_key(n) => BTreeSet::from([n.clone()]),
            Expr::Identifier(n, _) if flow.borrows.contains_key(n) => {
                flow.borrows[n].owners.clone()
            }
            _ => BTreeSet::new(),
        }
    }

    fn call(&mut self, callee: &Expr, args: &[Expr], flow: &mut Flow) {
        match callee {
            Expr::Identifier(name, span) => {
                if flow.borrows.contains_key(name) {
                    // Calling an inner function bound to a variable.
                    self.use_var(name, *span, flow, Usage::Read);
                }
                let releases = RELEASES.contains(&name.as_str());
                let signature = self.signatures.get(name).cloned().unwrap_or_default();
                let mut uses: Vec<Usage> = Vec::new();
                for (i, arg) in args.iter().enumerate() {
                    let param = match arg {
                        Expr::Named(n, _, _) => signature.params.iter().find(|(p, _)| p == n),
                        _ => signature.params.get(i),
                    };
                    let how = if releases && i == 0 {
                        Usage::Release
                    } else if i > 0 && STORES.contains(&name.as_str()) {
                        Usage::Move
                    } else if signature.changes.contains(&i) {
                        Usage::Change
                    } else {
                        match param.map(|p| &p.1) {
                            Some(Kind::Handle) => Usage::Move,
                            Some(Kind::Shared) => Usage::Lend,
                            Some(Kind::Mut) => Usage::LendMut,
                            _ => Usage::Read,
                        }
                    };
                    uses.push(how);
                }
                self.same_call(args, &uses, flow);
                for (i, (arg, how)) in args.iter().zip(uses).enumerate() {
                    if i > 0
                        && STORES.contains(&name.as_str())
                        && self.lend_into(&args[0], arg, flow)
                    {
                        continue;
                    }
                    self.expr(arg, flow, how);
                }
            }
            Expr::MemberAccess { object, member, .. } => {
                self.expr(object, flow, Usage::Read);
                let gives = (member == "give"
                    && matches!(object.as_ref(), Expr::Identifier(n, _) if n.split('#').next() == Some("agi_gen")))
                    || STORES.contains(&member.as_str());
                let how = if gives { Usage::Move } else { Usage::Read };
                for arg in args {
                    self.expr(arg, flow, how);
                }
            }
            other => {
                self.expr(other, flow, Usage::Read);
                for arg in args {
                    self.expr(arg, flow, Usage::Read);
                }
            }
        }
    }

    /// One owner given to one call twice, where one of the two changes it,
    /// lends it to change, moves or releases it (016I-05).
    fn same_call(&mut self, args: &[Expr], uses: &[Usage], flow: &Flow) {
        let mut seen: BTreeMap<String, Vec<Usage>> = BTreeMap::new();
        for (arg, how) in args.iter().zip(uses) {
            for owner in self.owners_of(arg, flow) {
                seen.entry(owner).or_default().push(*how);
            }
        }
        for (owner, hows) in seen {
            let exclusive = hows
                .iter()
                .any(|h| matches!(h, Usage::LendMut | Usage::Move | Usage::Release));
            if hows.len() > 1 && exclusive {
                let span = args
                    .iter()
                    .find(|a| self.owners_of(a, flow).contains(&owner))
                    .map_or(Span::default(), |a| a.span());
                self.error(
                    "E2406",
                    format!("`{owner}` is given to one call twice while one of them changes, takes or releases it; a mutable borrow excludes every other use"),
                    span,
                );
            }
        }
    }

    /// The names of variables an inner function uses from outside.
    fn captured(&self, function: &Function, flow: &Flow) -> Vec<String> {
        let mut used = BTreeSet::new();
        fn walk_expr(e: &Expr, used: &mut BTreeSet<String>) {
            match e {
                Expr::Identifier(n, _) => {
                    used.insert(n.clone());
                }
                Expr::Named(_, v, _) => walk_expr(v, used),
                Expr::Lambda(f) => walk_block(&f.body, used),
                Expr::ListLiteral(items, _) => items.iter().for_each(|i| walk_expr(i, used)),
                Expr::ObjectLiteral(fields, _) => {
                    fields.iter().for_each(|(_, v)| walk_expr(v, used))
                }
                Expr::MemberAccess { object, .. } => walk_expr(object, used),
                Expr::Index { object, index, .. } => {
                    walk_expr(object, used);
                    walk_expr(index, used);
                }
                Expr::Call { callee, args, .. } => {
                    walk_expr(callee, used);
                    args.iter().for_each(|a| walk_expr(a, used));
                }
                Expr::Binary { left, right, .. } => {
                    walk_expr(left, used);
                    walk_expr(right, used);
                }
                Expr::Unary { operand, .. } => walk_expr(operand, used),
                _ => {}
            }
        }
        fn walk_block(body: &[Stmt], used: &mut BTreeSet<String>) {
            for s in body {
                match s {
                    Stmt::Let { value, .. } => walk_expr(value, used),
                    Stmt::Assign { target, value, .. } => {
                        walk_expr(target, used);
                        walk_expr(value, used);
                    }
                    Stmt::Return { value: Some(v), .. } | Stmt::Expr(v) => walk_expr(v, used),
                    Stmt::If {
                        condition,
                        then_body,
                        else_body,
                        ..
                    } => {
                        walk_expr(condition, used);
                        walk_block(then_body, used);
                        walk_block(else_body, used);
                    }
                    Stmt::Match { subject, arms, .. } => {
                        walk_expr(subject, used);
                        for a in arms {
                            walk_block(&a.body, used);
                        }
                    }
                    Stmt::While {
                        condition, body, ..
                    } => {
                        walk_expr(condition, used);
                        walk_block(body, used);
                    }
                    Stmt::ForIn { iterable, body, .. } => {
                        walk_expr(iterable, used);
                        walk_block(body, used);
                    }
                    Stmt::Try {
                        body,
                        catch,
                        finally,
                        ..
                    } => {
                        walk_block(body, used);
                        if let Some((_, c)) = catch {
                            walk_block(c, used);
                        }
                        walk_block(finally, used);
                    }
                    _ => {}
                }
            }
        }
        walk_block(&function.body, &mut used);
        let params: BTreeSet<_> = function.params.iter().map(|p| p.name.clone()).collect();
        used.into_iter()
            .filter(|n| !params.contains(n))
            .filter(|n| flow.owners.contains_key(n) || flow.borrows.contains_key(n))
            .collect()
    }

    /// Checks an inner function's body with what it captures: owners as
    /// captured (read and changed there, never moved or released).
    fn inner_body(&mut self, function: &Function, flow: &Flow) {
        self.depth += 1;
        let mut inner = flow.clone();
        for s in inner.owners.values_mut() {
            if matches!(s, State::Owned | State::Empty) {
                *s = State::Captured;
            }
        }
        self.function(function, inner);
        self.depth -= 1;
    }

    /// `let f = fn ...`: `f` borrows what the function captures.
    fn bind_function(&mut self, name: &str, value: &Expr, flow: &mut Flow) {
        let Expr::Lambda(function) = value else {
            return;
        };
        let captured = self.captured(function, flow);
        if captured.is_empty() {
            return;
        }
        let mut owners = BTreeSet::new();
        let mut from_param = true;
        for c in &captured {
            if let Some(b) = flow.borrows.get(c) {
                owners.extend(b.owners.iter().cloned());
                from_param &= b.from_param;
            } else {
                owners.insert(c.clone());
                from_param = false;
            }
        }
        flow.borrows.insert(
            name.to_string(),
            Borrow {
                owners,
                mutable: true,
                shared_only: false,
                from_param,
                ended: None,
            },
        );
    }

    /// An inner function that goes somewhere else keeps what it captures
    /// for the rest of the function.
    fn escaping_function(&mut self, function: &Function, flow: &mut Flow) {
        let captured = self.captured(function, flow);
        self.inner_body(function, flow);
        for c in captured {
            if flow.borrows.contains_key(&c) {
                if !flow.borrows[&c].from_param {
                    self.error(
                        "E2409",
                        format!("an inner function that may outlive this call captures the borrow `{c}`"),
                        function.span,
                    );
                }
            } else {
                flow.pinned.insert(c);
            }
        }
    }

    /// Ends the borrows of an owner that this use conflicts with.
    fn end_borrows(&mut self, owner: &str, how: Usage, flow: &mut Flow, except: Option<&str>) {
        let reason: &'static str = match how {
            Usage::Read | Usage::Lend => "its owner was used while it borrowed to change",
            Usage::Change | Usage::LendMut => "its owner was changed or lent to change",
            Usage::Move => "its owner was moved or replaced",
            Usage::Release => "its owner was released",
        };
        for (name, b) in flow.borrows.iter_mut() {
            if Some(name.as_str()) == except || !b.owners.contains(owner) || b.ended.is_some() {
                continue;
            }
            let conflicts = match how {
                Usage::Read | Usage::Lend => b.mutable && b.owners.len() == 1 && !b.from_param,
                _ => true,
            };
            if conflicts {
                b.ended = Some(reason);
            }
        }
    }

    fn use_var(&mut self, name: &str, span: Span, flow: &mut Flow, how: Usage) {
        if let Some(b) = flow.borrows.get(name).cloned() {
            self.use_borrow(name, &b, span, how);
            return;
        }
        let Some(state) = flow.owners.get(name).copied() else {
            return;
        };
        let verb = match how {
            Usage::Read => "used",
            Usage::Change => "changed",
            Usage::Lend | Usage::LendMut => "lent",
            Usage::Move => "moved",
            Usage::Release => "released",
        };
        match state {
            State::Owned => {
                if matches!(how, Usage::Move | Usage::Release) && flow.pinned.contains(name) {
                    self.error(
                        "E2411",
                        format!(
                            "`{name}` is {verb} while an inner function that uses it may still run"
                        ),
                        span,
                    );
                }
                self.end_borrows(name, how, flow, None);
                match how {
                    Usage::Move => {
                        flow.owners.insert(name.to_string(), State::Moved);
                    }
                    Usage::Release => {
                        flow.owners.insert(name.to_string(), State::Released);
                    }
                    _ => {}
                }
            }
            State::Empty => {
                if matches!(how, Usage::Move | Usage::Release) {
                    flow.owners.insert(
                        name.to_string(),
                        if how == Usage::Move {
                            State::Moved
                        } else {
                            State::Released
                        },
                    );
                }
            }
            State::Captured => {
                if matches!(how, Usage::Move | Usage::Release) {
                    self.error(
                        "E2404",
                        format!("`{name}` is {verb} inside an inner function that only borrows it; the function may run later or more than once"),
                        span,
                    );
                }
            }
            State::Moved => self.error(
                "E2401",
                format!(
                    "`{name}` {verb} after it was moved; a handle has one owner and is not copied"
                ),
                span,
            ),
            State::Released => {
                let what = if how == Usage::Release {
                    "released twice".to_string()
                } else {
                    format!("{verb} after it was released")
                };
                self.error(
                    "E2402",
                    format!("`{name}` {what}; its resource has ended"),
                    span,
                );
            }
            State::MaybeMoved | State::MaybeReleased => {
                let was = if state == State::MaybeMoved {
                    "moved"
                } else {
                    "released"
                };
                self.error(
                    "E2403",
                    format!("`{name}` {verb} where it may already have been {was} on another path; give it a new value on every path first"),
                    span,
                );
            }
        }
    }

    fn use_borrow(&mut self, name: &str, b: &Borrow, span: Span, how: Usage) {
        if let Some(reason) = b.ended {
            self.error(
                "E2407",
                format!("the borrow `{name}` is used after it ended: {reason}; a borrow cannot outlive its owner"),
                span,
            );
            return;
        }
        match how {
            Usage::Move | Usage::Release => {
                let verb = if how == Usage::Move {
                    "moved"
                } else {
                    "released"
                };
                self.error(
                    "E2405",
                    format!("`{name}` is a borrow and cannot be {verb}; only its owner can"),
                    span,
                );
            }
            Usage::Change | Usage::LendMut if b.shared_only || !b.mutable => {
                self.error(
                    "E2408",
                    format!("`{name}` only borrows to read; the resource cannot be changed through it (use `&mut handle<T>`)"),
                    span,
                );
            }
            _ => {}
        }
    }
}
