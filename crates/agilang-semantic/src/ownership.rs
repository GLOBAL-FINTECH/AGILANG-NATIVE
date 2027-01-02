//! Ownership of resources (AGMEM-016I-01/02/03).
//!
//! A variable of type `handle<T>` owns the resource its handle names.
//! Giving it to another variable, to a parameter of type `handle<T>`, to a
//! field, an element or a list, returning it or yielding it moves it. After
//! that, the old variable cannot be used until it gets a new value.
//! `gpu_tensor_release` releases the resource; a released variable cannot
//! be used either. The handle is never copied: a move passes the same number
//! on, and the allocation stays where it is.
//!
//! The check follows the code as it runs, per function. It goes through
//! branches, `match`, loops (until the states stop changing, so a move in
//! one iteration is seen by the next), `break` and `continue`, early
//! returns, `throw`, `try`/`catch`/`finally`, inner functions and
//! generators. After a branch in which only some paths move or release a
//! variable, it is *possibly* moved and cannot be used either (E2403).
//!
//! States: uninitialized (not yet declared: not in the map), owned,
//! borrowed (captured by an inner function: it may be read there, not moved
//! or released), moved, released, possibly moved and possibly released
//! (conditionally initialized for later use).
//!
//! Reading the handle for a call that only uses the resource (the other
//! `gpu_tensor_*` calls, comparisons, a plain `i64`) borrows it and keeps
//! the owner. Not checked here: handles read out of fields and lists
//! (016I-12 types the AMI descriptors), leaks (016I-09), and borrows that
//! outlive their owner (016I-04 to 06).

use super::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Owned,
    /// Captured by an inner function: it may be read, not moved or released.
    Borrowed,
    Moved(Span),
    Released(Span),
    MaybeMoved(Span),
    MaybeReleased(Span),
}

fn join_state(a: State, b: State) -> State {
    use State::*;
    match (a, b) {
        _ if a == b => a,
        (Borrowed, other) | (other, Borrowed) => other,
        (Released(s) | MaybeReleased(s), _) | (_, Released(s) | MaybeReleased(s)) => {
            MaybeReleased(s)
        }
        (Moved(s) | MaybeMoved(s), _) | (_, Moved(s) | MaybeMoved(s)) => MaybeMoved(s),
        _ => a,
    }
}

type Flow = BTreeMap<String, State>;

fn join(a: Option<Flow>, b: Option<Flow>) -> Option<Flow> {
    match (a, b) {
        (None, b) => b,
        (a, None) => a,
        (Some(mut a), Some(b)) => {
            // A variable missing on one side was declared inside the branch.
            a.retain(|name, _| b.contains_key(name));
            for (name, state) in a.iter_mut() {
                *state = join_state(*state, b[name]);
            }
            Some(a)
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Usage {
    /// Only the value is read: the owner keeps the resource.
    Read,
    /// Ownership goes elsewhere.
    Move,
    /// The resource ends.
    Release,
}

/// What the check knows about a function: which parameters take ownership,
/// and whether its result is a handle.
#[derive(Default, Clone)]
pub(super) struct Signature {
    pub params: Vec<(String, bool)>,
    pub returns_handle: bool,
}

/// Calls that end the resource of their first argument.
const RELEASES: &[&str] = &["gpu_tensor_release"];

/// Calls that keep their arguments after the first (the list) in memory.
const STORES: &[&str] = &["append", "push", "list_push", "insert"];

struct Loop {
    breaks: Option<Flow>,
    continues: Option<Flow>,
}

struct Checker<'a> {
    signatures: &'a HashMap<String, Signature>,
    is_handle: &'a dyn Fn(&str) -> bool,
    errors: Vec<Diagnostic>,
    seen: BTreeSet<(usize, usize, &'static str)>,
    loops: Vec<Loop>,
    /// For each `try` around: the join of every state its body went through
    /// (where an error may have come from).
    tries: Vec<Option<Flow>>,
}

pub(super) fn check(
    program: &Program,
    signatures: &HashMap<String, Signature>,
    is_handle: &dyn Fn(&str) -> bool,
) -> Vec<Diagnostic> {
    let mut checker = Checker {
        signatures,
        is_handle,
        errors: Vec::new(),
        seen: BTreeSet::new(),
        loops: Vec::new(),
        tries: Vec::new(),
    };
    for function in &program.functions {
        checker.function(function, Flow::new());
    }
    checker.errors
}

impl Checker<'_> {
    fn error(&mut self, code: &'static str, message: String, span: Span) {
        if self.seen.insert((span.start, span.end, code)) {
            self.errors.push(Diagnostic::error(code, message, span));
        }
    }

    fn function(&mut self, function: &Function, mut flow: Flow) {
        for param in &function.params {
            flow.remove(&param.name);
            if param.ty.as_ref().is_some_and(|t| (self.is_handle)(&t.name)) {
                flow.insert(param.name.clone(), State::Owned);
            }
        }
        let loops = std::mem::take(&mut self.loops);
        let tries = std::mem::take(&mut self.tries);
        self.block(&function.body, Some(flow));
        self.loops = loops;
        self.tries = tries;
    }

    /// Whether the value of the expression is a handle the check follows.
    fn gives_handle(&self, expr: &Expr, flow: &Flow) -> bool {
        match expr {
            Expr::Identifier(name, _) => flow.contains_key(name),
            Expr::Call { callee, .. } => match callee.as_ref() {
                Expr::Identifier(name, _) => {
                    self.signatures.get(name).is_some_and(|s| s.returns_handle)
                }
                _ => false,
            },
            _ => false,
        }
    }

    fn block(&mut self, body: &[Stmt], flow: Option<Flow>) -> Option<Flow> {
        let outer: Option<Flow> = flow.clone();
        let mut flow = flow;
        for stmt in body {
            let Some(current) = flow else {
                // Lines after a return: not run.
                break;
            };
            flow = self.stmt(stmt, current);
            if let (Some(acc), Some(now)) = (self.tries.last_mut(), flow.as_ref()) {
                *acc = join(acc.take(), Some(now.clone()));
            }
        }
        // Variables declared in the block end with it; an outer variable of
        // the same name comes back with its own state.
        let outer = outer?;
        flow.map(|mut inner| {
            inner.retain(|name, _| outer.contains_key(name));
            inner
        })
    }

    fn stmt(&mut self, stmt: &Stmt, mut flow: Flow) -> Option<Flow> {
        match stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                let tracked = match ty {
                    Some(ty) => (self.is_handle)(&ty.name),
                    None => self.gives_handle(value, &flow),
                };
                let how = if tracked { Usage::Move } else { Usage::Read };
                self.expr(value, &mut flow, how);
                flow.remove(name);
                if tracked {
                    flow.insert(name.clone(), State::Owned);
                }
                Some(flow)
            }
            Stmt::Assign { target, value, .. } => {
                match target {
                    Expr::Identifier(name, _) if flow.contains_key(name) => {
                        self.expr(value, &mut flow, Usage::Move);
                        flow.insert(name.clone(), State::Owned);
                    }
                    Expr::Identifier(..) => self.expr(value, &mut flow, Usage::Read),
                    _ => {
                        // Stored in memory: the field or element owns it now.
                        self.expr(value, &mut flow, Usage::Move);
                        self.place(target, &mut flow);
                    }
                }
                Some(flow)
            }
            Stmt::Return { value, .. } => {
                if let Some(value) = value {
                    self.expr(value, &mut flow, Usage::Move);
                }
                None
            }
            Stmt::Break { .. } => {
                if let Some(l) = self.loops.last_mut() {
                    l.breaks = join(l.breaks.take(), Some(flow));
                }
                None
            }
            Stmt::Continue { .. } => {
                if let Some(l) = self.loops.last_mut() {
                    l.continues = join(l.continues.take(), Some(flow));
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
                let then_flow = self.block(then_body, Some(flow.clone()));
                let else_flow = self.block(else_body, Some(flow));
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
                            arm_flow.remove(n);
                        }
                    }
                    if let Some(guard) = &arm.guard {
                        self.expr(guard, &mut arm_flow, Usage::Read);
                    }
                    let end = self.block(&arm.body, Some(arm_flow));
                    after = join(
                        after,
                        end.map(|mut e| {
                            e.retain(|n, _| flow.contains_key(n));
                            e
                        }),
                    );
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
                    |this, flow| {
                        this.expr(condition, flow, Usage::Read);
                    },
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
                self.repeat(flow, false, |_, _| {}, body, &names)
            }
            Stmt::Expr(expr) => {
                self.expr(expr, &mut flow, Usage::Read);
                let throws = matches!(expr, Expr::Call { callee, .. }
                    if matches!(callee.as_ref(), Expr::Identifier(n, _) if n == "throw"));
                if throws {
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
                let raised = self.tries.pop().flatten();
                let raised = raised.map(|mut r| {
                    r.retain(|n, _| flow.contains_key(n));
                    r
                });
                let mut after = body_end.clone();
                if let Some((name, lines)) = catch {
                    // The error may have come from anywhere in the body.
                    let entry = raised.clone().map(|mut f| {
                        if let Some(n) = name {
                            f.remove(n);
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
                        // Only left by an error or a return: still checked.
                        self.block(finally, raised.or(body_end));
                        None
                    }
                }
            }
        }
    }

    /// A loop: the body runs from the join of the entry and the end of every
    /// iteration until nothing changes; after it, the condition was false
    /// (unless the loop never ends by itself) or a `break` was taken.
    fn repeat(
        &mut self,
        entry: Flow,
        forever: bool,
        mut head_check: impl FnMut(&mut Self, &mut Flow),
        body: &[Stmt],
        names: &[String],
    ) -> Option<Flow> {
        let mut head = entry.clone();
        let mut breaks = None;
        for _ in 0..8 {
            let mut start = head.clone();
            head_check(self, &mut start);
            let mut inside = start.clone();
            for n in names {
                inside.remove(n);
            }
            self.loops.push(Loop {
                breaks: None,
                continues: None,
            });
            let end = self.block(body, Some(inside));
            let l = self.loops.pop().expect("loop");
            breaks = l.breaks;
            let back = join(end, l.continues).map(|mut f| {
                f.retain(|n, _| entry.contains_key(n));
                for n in names {
                    if let Some(s) = start.get(n) {
                        f.insert(n.clone(), *s);
                    }
                }
                f
            });
            let next = join(Some(head.clone()), back).expect("head");
            if next == head {
                head = start;
                break;
            }
            head = next;
        }
        let breaks = breaks.map(|mut f| {
            f.retain(|n, _| entry.contains_key(n));
            f
        });
        if forever {
            breaks
        } else {
            join(Some(head), breaks)
        }
    }

    /// The parts of an assignment target that are read.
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
            Expr::Lambda(function) => self.inner_function(function, flow),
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
                    // The right side may not run.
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

    fn call(&mut self, callee: &Expr, args: &[Expr], flow: &mut Flow) {
        match callee {
            Expr::Identifier(name, _) => {
                let releases = RELEASES.contains(&name.as_str());
                let signature = self.signatures.get(name).cloned();
                for (i, arg) in args.iter().enumerate() {
                    let how = if releases && i == 0 {
                        Usage::Release
                    } else if i > 0 && STORES.contains(&name.as_str()) {
                        Usage::Move
                    } else if let Some(sig) = &signature {
                        let takes = match arg {
                            Expr::Named(n, _, _) => {
                                sig.params.iter().find(|(p, _)| p == n).is_some_and(|p| p.1)
                            }
                            _ => sig.params.get(i).is_some_and(|p| p.1),
                        };
                        if takes {
                            Usage::Move
                        } else {
                            Usage::Read
                        }
                    } else {
                        Usage::Read
                    };
                    self.expr(arg, flow, how);
                }
            }
            Expr::MemberAccess { object, member, .. } => {
                self.expr(object, flow, Usage::Read);
                // `yield x` is `agi_gen.give(x)`: the consumer gets it.
                let gives = (member == "give"
                    && matches!(object.as_ref(), Expr::Identifier(n, _) if n == "agi_gen"))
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

    /// An inner function (or `fn(...) =>` value) may run later, any number
    /// of times: it may read the handles it captures, not move or release
    /// them.
    fn inner_function(&mut self, function: &Function, flow: &Flow) {
        let captured: Flow = flow
            .iter()
            .map(|(n, s)| {
                let s = if *s == State::Owned {
                    State::Borrowed
                } else {
                    *s
                };
                (n.clone(), s)
            })
            .collect();
        self.function(function, captured);
    }

    fn use_var(&mut self, name: &str, span: Span, flow: &mut Flow, how: Usage) {
        let Some(state) = flow.get(name).copied() else {
            return;
        };
        let verb = match how {
            Usage::Read => "used",
            Usage::Move => "moved",
            Usage::Release => "released",
        };
        match state {
            State::Owned => match how {
                Usage::Read => {}
                Usage::Move => {
                    flow.insert(name.to_string(), State::Moved(span));
                }
                Usage::Release => {
                    flow.insert(name.to_string(), State::Released(span));
                }
            },
            State::Borrowed => {
                if how != Usage::Read {
                    self.error(
                        "E2404",
                        format!(
                            "`{name}` is {verb} inside an inner function that only borrows it; the function may run later or more than once"
                        ),
                        span,
                    );
                }
            }
            State::Moved(_) => self.error(
                "E2401",
                format!(
                    "`{name}` {verb} after it was moved; a handle has one owner and is not copied"
                ),
                span,
            ),
            State::Released(_) => {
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
            State::MaybeMoved(_) | State::MaybeReleased(_) => {
                let was = if matches!(state, State::MaybeMoved(_)) {
                    "moved"
                } else {
                    "released"
                };
                self.error(
                    "E2403",
                    format!(
                        "`{name}` {verb} where it may already have been {was} on another path; give it a new value on every path first"
                    ),
                    span,
                );
            }
        }
        // After an error the variable counts as gone, so one mistake is
        // reported once.
        if !matches!(state, State::Owned | State::Borrowed) && how != Usage::Read {
            flow.insert(name.to_string(), state);
        }
    }
}
