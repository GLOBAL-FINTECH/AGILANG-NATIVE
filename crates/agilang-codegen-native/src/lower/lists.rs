//! The methods of the prelude's `List<T>` (std/prelude/collections.agi) that
//! run in every loop: `x[i]`, `x.push(v)`, `x.size()` and `for v in x`. Each
//! call is made in place, as a C compiler inlines the C backend's functions:
//!
//! | Method | In place | Still a call |
//! | --- | --- | --- |
//! | `place(i)` | `0 <= i < count`: the element's address | a negative or wrong index |
//! | `push(v)` | room left: store and count | a full list (it grows) |
//! | `size()`, `is_empty()`, `next_index(i)`, `item_at(i)` | always | |
//!
//! The call in the last column is the method itself, so a negative index, an
//! error or a list that grows does exactly what it did before. A method is
//! only made in place when its body is the prelude's (checked by its shape),
//! so a class of the program's own that is called `List` stays a call.
//!
//! The list object is `{body: ptr<ListBody<T>>}` and the body
//! `{items: ptr<T>, count: i64, room: i64}`.

use super::*;

const ITEMS: i32 = 0;
const COUNT: i32 = 8;
const ROOM: i32 = 16;

fn returns(body: &[HirStmt]) -> Option<&HirExpr> {
    match body {
        [HirStmt::Return { value: Some(v), .. }] => Some(v),
        _ => None,
    }
}

/// `self.body.<field>`, where `self.body` is a pointer that the compiler
/// reads as `self.body[0]`.
fn body_field(e: &HirExpr, field: &str) -> bool {
    let HirExpr::MemberAccess { object, member, .. } = e else {
        return false;
    };
    let body: &HirExpr = match &**object {
        HirExpr::Index { object, index, .. } if matches!(&**index, HirExpr::Integer(0, ..)) => {
            object
        }
        other => other,
    };
    member == field
        && matches!(body, HirExpr::MemberAccess { object, member, .. }
            if member == "body" && matches!(&**object, HirExpr::Identifier(name, ..) if name == "self"))
}

fn calls(e: &HirExpr, method: &str) -> bool {
    matches!(e, HirExpr::Call { callee, .. } if callee_name(callee).ends_with(method))
}

/// Which prelude method this is, when the body is the prelude's.
fn prelude_method(function: &HirFunction) -> Option<&'static str> {
    let (class, method) = function.name.split_once("__")?;
    if !(class == "List" || class.starts_with("List_of_")) || !function.is_method() {
        return None;
    }
    let body = &function.body;
    let shaped = match method {
        // return self.body.items + self.index(i)
        "place" => returns(body).is_some_and(|v| {
            matches!(v, HirExpr::Binary { op: HirBinaryOp::Add, left, right, .. }
                if body_field(left, "items") && calls(right, "__index"))
        }),
        // if self.body.count == self.body.room: self.reserve(...)
        // self.body.items[self.body.count] = value
        // self.body.count += 1
        "push" => {
            matches!(body.as_slice(), [HirStmt::If { then_body, else_body, .. }, HirStmt::Assign { target, .. }, HirStmt::Assign { .. }]
            if else_body.is_empty()
                && matches!(then_body.as_slice(), [HirStmt::Expr(e)] if calls(e, "__reserve"))
                && matches!(target, HirExpr::Index { object, index, .. }
                    if body_field(object, "items") && body_field(index, "count")))
        }
        // return self.body.count
        "size" => returns(body).is_some_and(|v| body_field(v, "count")),
        // return self.body.count == 0
        "is_empty" => returns(body).is_some_and(|v| {
            matches!(v, HirExpr::Binary { op: HirBinaryOp::Equal, left, right, .. }
                if body_field(left, "count") && matches!(&**right, HirExpr::Integer(0, ..)))
        }),
        // if i < self.body.count: return i
        // return -1
        "next_index" => {
            matches!(body.as_slice(), [HirStmt::If { condition, then_body, else_body, .. }, HirStmt::Return { .. }]
            if else_body.is_empty() && then_body.len() == 1
                && matches!(condition, HirExpr::Binary { op: HirBinaryOp::Less, right, .. } if body_field(right, "count")))
        }
        // return self.body.items[i]
        "item_at" => returns(body).is_some_and(|v| {
            matches!(v, HirExpr::Index { object, index, .. }
                if body_field(object, "items") && matches!(&**index, HirExpr::Identifier(..)))
        }),
        _ => false,
    };
    shaped.then_some(match method {
        "place" => "place",
        "push" => "push",
        "size" => "size",
        "is_empty" => "is_empty",
        "next_index" => "next_index",
        _ => "item_at",
    })
}

/// Whether this is the prelude's `List<T>.place`.
pub(super) fn is_prelude_place(function: &HirFunction) -> bool {
    prelude_method(function) == Some("place")
}

/// The element type of `List_of_T`, from a parameter or result of `T`.
fn element(function: &HirFunction, method: &str) -> Option<Type> {
    Some(match method {
        "place" => match &function.return_type {
            Type::Pointer(inner) => (**inner).clone(),
            _ => return None,
        },
        "push" => function.params.get(1)?.ty.clone(),
        "item_at" => function.return_type.clone(),
        _ => Type::I64,
    })
}

impl<'f, 'm, 'a> Lowering<'f, 'm, 'a> {
    /// A prelude list method made in place, or None to call it.
    pub(super) fn list_method(
        &mut self,
        function: &'a HirFunction,
        args: &[Val],
        raw: &'a [HirExpr],
        span: Span,
    ) -> Res<Option<Val>> {
        if self.unit != Unit::Program || std::env::var_os("AGILANG_NO_INLINE_LISTS").is_some() {
            return Ok(None);
        }
        let Some(method) = prelude_method(function) else {
            return Ok(None);
        };
        let Some(inner) = element(function, method) else {
            return Ok(None);
        };
        let Ok(item) = self.module.ty(&inner, span) else {
            return Ok(None);
        };
        // The object arrives as its address.
        if args.is_empty() || !args[0].ty.is_memory() {
            return Ok(None);
        }
        let number = item.is_number() || item == Ty::Bool;
        let size = i64::from(self.module.layout(item).0);
        let object = args[0].v;
        // Items and length read before the loop, when nothing in it can
        // change them.
        let known = match raw.first() {
            Some(HirExpr::Identifier(name, ..)) => self.headers.get(name.as_str()).copied(),
            _ => None,
        };
        if let (Some((items, count)), "place" | "size") = (known, method) {
            let count = self.b.use_var(count);
            if method == "size" {
                return Ok(Some(Val {
                    v: count,
                    ty: Ty::I64,
                }));
            }
            let i = self.convert(args[1], Ty::I64, span)?;
            let inside = self.b.ins().icmp(IntCC::UnsignedLessThan, i, count);
            let quick = self.b.create_block();
            let slow = self.b.create_block();
            let done = self.b.create_block();
            self.b.append_block_param(done, types::I64);
            self.b.set_cold_block(slow);
            self.b.ins().brif(inside, quick, &[], slow, &[]);
            self.b.switch_to_block(slow);
            self.flush_pushes();
            let called = self.call(self.unit, &function.name, args, span)?;
            self.b.ins().jump(done, &[ir::BlockArg::Value(called.v)]);
            self.b.switch_to_block(quick);
            let items = self.b.use_var(items);
            let offset = self.b.ins().imul_imm_s(i, size);
            let address = self.b.ins().iadd(items, offset);
            self.b.ins().jump(done, &[ir::BlockArg::Value(address)]);
            self.b.switch_to_block(done);
            return Ok(Some(Val {
                v: self.b.block_params(done)[0],
                ty: Ty::Pointer,
            }));
        }
        let body = self.load(Ty::I64, object, 0).v;
        let word = |v| Val { v, ty: Ty::I64 };
        match method {
            "size" => Ok(Some(word(self.load(Ty::I64, body, COUNT).v))),
            "is_empty" => {
                let count = self.load(Ty::I64, body, COUNT).v;
                let v = self.b.ins().icmp_imm_s(IntCC::Equal, count, 0);
                Ok(Some(Val { v, ty: Ty::Bool }))
            }
            "next_index" => {
                let i = self.convert(args[1], Ty::I64, span)?;
                let count = self.load(Ty::I64, body, COUNT).v;
                let inside = self.b.ins().icmp(IntCC::SignedLessThan, i, count);
                let none = self.int(-1);
                let v = self.b.ins().select(inside, i, none);
                Ok(Some(word(v)))
            }
            "item_at" if number => {
                let i = self.convert(args[1], Ty::I64, span)?;
                let items = self.load(Ty::I64, body, ITEMS).v;
                let offset = self.b.ins().imul_imm_s(i, size);
                let address = self.b.ins().iadd(items, offset);
                Ok(Some(self.load(item, address, 0)))
            }
            "place" => {
                let i = self.convert(args[1], Ty::I64, span)?;
                let count = self.load(Ty::I64, body, COUNT).v;
                let inside = self.b.ins().icmp(IntCC::UnsignedLessThan, i, count);
                let quick = self.b.create_block();
                let slow = self.b.create_block();
                let done = self.b.create_block();
                self.b.append_block_param(done, types::I64);
                self.b.set_cold_block(slow);
                self.b.ins().brif(inside, quick, &[], slow, &[]);
                self.b.switch_to_block(slow);
                self.flush_pushes();
                let called = self.call(self.unit, &function.name, args, span)?;
                self.b.ins().jump(done, &[ir::BlockArg::Value(called.v)]);
                self.b.switch_to_block(quick);
                let items = self.load(Ty::I64, body, ITEMS).v;
                let offset = self.b.ins().imul_imm_s(i, size);
                let address = self.b.ins().iadd(items, offset);
                self.b.ins().jump(done, &[ir::BlockArg::Value(address)]);
                self.b.switch_to_block(done);
                Ok(Some(Val {
                    v: self.b.block_params(done)[0],
                    ty: Ty::Pointer,
                }))
            }
            "push" if number && self.pushed_name(raw).is_some() => {
                let name = self.pushed_name(raw).unwrap();
                let p = self.pushes[&name];
                let value = self.convert(args[1], item, span)?;
                let count = self.b.use_var(p.count);
                let room = self.b.use_var(p.room);
                let fits = self.b.ins().icmp(IntCC::SignedLessThan, count, room);
                let quick = self.b.create_block();
                let slow = self.b.create_block();
                let done = self.b.create_block();
                self.b.set_cold_block(slow);
                self.b.ins().brif(fits, quick, &[], slow, &[]);
                // Full: as the method does it, then read the list again.
                self.b.switch_to_block(slow);
                self.flush_pushes();
                self.call(self.unit, &function.name, args, span)?;
                self.reload_push(p);
                self.b.ins().jump(done, &[]);
                self.b.switch_to_block(quick);
                let items = self.b.use_var(p.items);
                let offset = self.b.ins().imul_imm_s(count, size);
                let address = self.b.ins().iadd(items, offset);
                self.store(Val { v: value, ty: item }, address, 0);
                let more = self.b.ins().iadd_imm_s(count, 1);
                self.b.def_var(p.count, more);
                self.b.ins().jump(done, &[]);
                self.b.switch_to_block(done);
                Ok(Some(word(self.int(0))))
            }
            "push" if number => {
                let value = self.convert(args[1], item, span)?;
                let count = self.load(Ty::I64, body, COUNT).v;
                let room = self.load(Ty::I64, body, ROOM).v;
                let fits = self.b.ins().icmp(IntCC::SignedLessThan, count, room);
                let quick = self.b.create_block();
                let slow = self.b.create_block();
                let done = self.b.create_block();
                self.b.set_cold_block(slow);
                self.b.ins().brif(fits, quick, &[], slow, &[]);
                self.b.switch_to_block(slow);
                self.call(self.unit, &function.name, args, span)?;
                self.b.ins().jump(done, &[]);
                self.b.switch_to_block(quick);
                let items = self.load(Ty::I64, body, ITEMS).v;
                let offset = self.b.ins().imul_imm_s(count, size);
                let address = self.b.ins().iadd(items, offset);
                self.store(Val { v: value, ty: item }, address, 0);
                let more = self.b.ins().iadd_imm_s(count, 1);
                self.b.ins().store(flags(), more, body, COUNT);
                self.b.ins().jump(done, &[]);
                self.b.switch_to_block(done);
                Ok(Some(word(self.int(0))))
            }
            _ => Ok(None),
        }
    }
}

/// Whether nothing in the loop can change a list of the prelude: no calls
/// but the in-place list methods that only read (and pure number
/// functions), no writes through pointers, no assignment to the lists.
fn calm(program: &HirProgram, body: &[HirStmt], lists: &mut Vec<String>) -> bool {
    calm_with(program, body, lists, &[])
}

fn calm_with(
    program: &HirProgram,
    body: &[HirStmt],
    lists: &mut Vec<String>,
    pushes: &[String],
) -> bool {
    let mut ok = true;
    walk(body, &mut |e| match e {
        HirExpr::Call { callee, args, .. } => {
            let name = callee_name(callee);
            let method = find(program, name).and_then(prelude_method);
            let reads = method.is_some_and(|m| {
                matches!(m, "place" | "size" | "is_empty" | "next_index" | "item_at")
            });
            let pushed = method == Some("push")
                && matches!(args.first(), Some(HirExpr::Identifier(l, ..)) if pushes.contains(l));
            if pushed {
            } else if reads {
                if let Some(HirExpr::Identifier(list, Type::Struct(_), _)) = args.first() {
                    if !lists.contains(list) {
                        lists.push(list.clone());
                    }
                }
            } else if !matches!(
                name,
                "to_f64" | "to_i64" | "abs" | "sqrt" | "floor" | "ceil" | "min" | "max"
            ) {
                ok = false;
            }
        }
        // A pointer of the program could reach a list's body.
        HirExpr::Index { object, .. }
            if matches!(object.ty(), Type::Pointer(_))
                && !matches!(object.as_ref(), HirExpr::Call { .. }) =>
        {
            ok = false;
        }
        _ => {}
    });
    fn assigns(body: &[HirStmt], names: &[String]) -> bool {
        body.iter().any(|s| match s {
            HirStmt::Assign {
                target: HirExpr::Identifier(n, ..),
                ..
            }
            | HirStmt::Let { name: n, .. } => names.contains(n),
            HirStmt::If {
                then_body,
                else_body,
                ..
            } => assigns(then_body, names) || assigns(else_body, names),
            HirStmt::While { body, .. } | HirStmt::ForIn { body, .. } => assigns(body, names),
            HirStmt::Match { arms, .. } => arms.iter().any(|a| assigns(&a.body, names)),
            _ => false,
        })
    }
    let structured = body
        .iter()
        .all(|s| !matches!(s, HirStmt::Match { .. } | HirStmt::ForIn { .. }));
    ok && structured && !assigns(body, lists) && !assigns(body, pushes)
}

/// A loop that runs `end - counter` turns: `counter < end` with an end that
/// the loop does not change, the counter grown by 1 once a turn and nowhere
/// else, and no break, continue, return or inner loop. Gives the counter,
/// the end and the statements of a turn (without the step).
fn counted_loop<'a>(
    condition: &'a HirExpr,
    body: &'a [HirStmt],
) -> Option<(&'a str, &'a HirExpr, &'a [HirStmt])> {
    let HirExpr::Binary {
        left,
        op: HirBinaryOp::Less,
        right: end,
        ..
    } = condition
    else {
        return None;
    };
    let HirExpr::Identifier(counter, Type::I64, _) = left.as_ref() else {
        return None;
    };
    let is_step = |s: &HirStmt| {
        matches!(s, HirStmt::Assign {
            target: HirExpr::Identifier(name, ..),
            value: HirExpr::Binary { left, op: HirBinaryOp::Add, right, .. },
            ..
        } if name == counter
            && matches!(left.as_ref(), HirExpr::Identifier(n, ..) if n == counter)
            && matches!(right.as_ref(), HirExpr::Integer(1, ..)))
    };
    let rest: &[HirStmt] = match body {
        [HirStmt::Let {
            value: HirExpr::Identifier(from, ..),
            ..
        }, step, rest @ ..]
            if from == counter && is_step(step) =>
        {
            rest
        }
        [rest @ .., last] if is_step(last) => rest,
        _ => return None,
    };
    fn plain(body: &[HirStmt], counter: &str) -> bool {
        body.iter().all(|s| match s {
            HirStmt::Let { name, .. } => name != counter,
            HirStmt::Assign { target, .. } => {
                !matches!(target, HirExpr::Identifier(n, ..) if n == counter)
            }
            HirStmt::Expr(_) => true,
            HirStmt::If {
                then_body,
                else_body,
                ..
            } => plain(then_body, counter) && plain(else_body, counter),
            _ => false,
        })
    }
    // The end: a number or names that the loop does not assign.
    let mut names = vec![];
    walk_expr(end, &mut |e| {
        if let HirExpr::Identifier(n, ..) = e {
            names.push(n.as_str());
        }
    });
    let fixed = !matches!(end.as_ref(), HirExpr::Call { .. })
        && names
            .iter()
            .all(|n| *n != counter.as_str() && !assigns_name(rest, n));
    (plain(rest, counter) && fixed).then_some((counter, end, rest))
}

fn assigns_name(body: &[HirStmt], name: &str) -> bool {
    body.iter().any(|s| match s {
        HirStmt::Assign {
            target: HirExpr::Identifier(n, ..),
            ..
        }
        | HirStmt::Let { name: n, .. } => n == name,
        HirStmt::If {
            then_body,
            else_body,
            ..
        } => assigns_name(then_body, name) || assigns_name(else_body, name),
        _ => false,
    })
}

/// The lists the turn pushes to (numbers or true/false only), with the most
/// pushes one turn can make to each.
fn pushed_lists(program: &HirProgram, body: &[HirStmt], out: &mut Vec<(String, i64)>) -> bool {
    fn count(program: &HirProgram, body: &[HirStmt], found: &mut HashMap<String, i64>) -> bool {
        for s in body {
            match s {
                HirStmt::Expr(HirExpr::Call { callee, args, .. }) => {
                    let name = callee_name(callee);
                    let Some(function) = find(program, name) else {
                        continue;
                    };
                    if prelude_method(function) != Some("push") {
                        continue;
                    }
                    let Some(HirExpr::Identifier(list, Type::Struct(_), _)) = args.first() else {
                        return false;
                    };
                    let element = &function.params[1].ty;
                    if !(element.is_numeric() || *element == Type::Bool) {
                        return false;
                    }
                    *found.entry(list.clone()).or_insert(0) += 1;
                }
                HirStmt::If {
                    then_body,
                    else_body,
                    ..
                } => {
                    let mut a = HashMap::new();
                    let mut b = HashMap::new();
                    if !count(program, then_body, &mut a) || !count(program, else_body, &mut b) {
                        return false;
                    }
                    // A turn takes one branch: the larger count of the two.
                    let keys: HashSet<String> = a.keys().chain(b.keys()).cloned().collect();
                    for k in keys {
                        let most = a
                            .get(&k)
                            .copied()
                            .unwrap_or(0)
                            .max(b.get(&k).copied().unwrap_or(0));
                        *found.entry(k).or_insert(0) += most;
                    }
                }
                _ => {}
            }
        }
        true
    }
    let mut found = HashMap::new();
    if !count(program, body, &mut found) {
        return false;
    }
    out.extend(found);
    true
}

impl<'f, 'm, 'a> Lowering<'f, 'm, 'a> {
    /// Before a loop in which nothing can change them: the items and the
    /// length of the prelude lists it reads, once. Gives the headers from
    /// before, to put back after the loop.
    pub(super) fn hoist_headers(
        &mut self,
        condition: &'a HirExpr,
        body: &'a [HirStmt],
    ) -> HashMap<String, (Variable, Variable)> {
        let before = self.headers.clone();
        if self.unit != Unit::Program || std::env::var_os("AGILANG_NO_INLINE_LISTS").is_some() {
            return before;
        }
        let mut lists = vec![];
        let program = self.module.program;
        let whole = [HirStmt::Expr(condition.clone())];
        if !calm(program, body, &mut lists)
            || lists.is_empty()
            || !calm(program, &whole, &mut lists.clone())
        {
            return before;
        }
        // The condition's lists count too.
        let mut all = lists.clone();
        calm(program, &whole, &mut all);
        for name in all {
            if self.headers.contains_key(&name) {
                continue;
            }
            let object = match self.local(&name) {
                Some(Local::Memory(slot, Ty::Struct(_))) => {
                    self.b.ins().stack_addr(types::I64, slot, 0)
                }
                Some(Local::Object(variable, Ty::Struct(_))) => self.b.use_var(variable),
                _ => continue,
            };
            let body = self.load(Ty::I64, object, 0).v;
            let items = self.load(Ty::I64, body, ITEMS).v;
            let count = self.load(Ty::I64, body, COUNT).v;
            let (a, b) = (
                self.b.declare_var(types::I64),
                self.b.declare_var(types::I64),
            );
            self.b.def_var(a, items);
            self.b.def_var(b, count);
            self.headers.insert(name, (a, b));
        }
        before
    }
}

/// A list that a counted loop pushes to.
#[derive(Clone, Copy)]
pub(super) struct Pushed {
    body: Variable,
    items: Variable,
    count: Variable,
    room: Variable,
}

/// Reserved at most ahead of a loop: larger loops grow the list as before.
const RESERVE_LIMIT: i64 = 1 << 26;

impl<'f, 'm, 'a> Lowering<'f, 'm, 'a> {
    fn pushed_name(&self, raw: &[HirExpr]) -> Option<String> {
        match raw.first() {
            Some(HirExpr::Identifier(name, ..)) if self.pushes.contains_key(name.as_str()) => {
                Some(name.clone())
            }
            _ => None,
        }
    }

    /// The lengths back to memory (before a call, and when the loop ends).
    pub(super) fn flush_pushes(&mut self) {
        let all: Vec<Pushed> = self.pushes.values().copied().collect();
        for p in all {
            let body = self.b.use_var(p.body);
            let count = self.b.use_var(p.count);
            self.b.ins().store(flags(), count, body, COUNT);
        }
    }

    fn reload_push(&mut self, p: Pushed) {
        let body = self.b.use_var(p.body);
        let items = self.load(Ty::I64, body, ITEMS).v;
        let count = self.load(Ty::I64, body, COUNT).v;
        let room = self.load(Ty::I64, body, ROOM).v;
        self.b.def_var(p.items, items);
        self.b.def_var(p.count, count);
        self.b.def_var(p.room, room);
    }

    /// Before a counted loop that only pushes numbers to some lists (and
    /// reads others): room for all its pushes at once, and the lists'
    /// lengths in variables. Gives the lists, for finish_pushes.
    pub(super) fn prepare_pushes(
        &mut self,
        condition: &'a HirExpr,
        body: &'a [HirStmt],
    ) -> Res<Vec<String>> {
        if self.unit != Unit::Program || std::env::var_os("AGILANG_NO_INLINE_LISTS").is_some() {
            return Ok(vec![]);
        }
        let program = self.module.program;
        let Some((counter, end, rest)) = counted_loop(condition, body) else {
            return Ok(vec![]);
        };
        let mut found = vec![];
        if !pushed_lists(program, rest, &mut found) || found.is_empty() {
            return Ok(vec![]);
        }
        let names: Vec<String> = found.iter().map(|(n, _)| n.clone()).collect();
        let mut reads = vec![];
        let whole = [HirStmt::Expr(condition.clone())];
        if !calm_with(program, body, &mut reads, &names)
            || !calm_with(program, &whole, &mut reads, &[])
            || reads.iter().any(|r| names.contains(r))
            || names
                .iter()
                .any(|n| self.pushes.contains_key(n) || self.headers.contains_key(n))
        {
            return Ok(vec![]);
        }
        let Some(Local::Scalar(counter, Ty::I64)) = self.local(counter) else {
            return Ok(vec![]);
        };
        // The push methods, to find each list's reserve.
        let mut plans = vec![];
        for (name, most) in &found {
            let (object, ty) = match self.local(name) {
                Some(Local::Memory(slot, ty @ Ty::Struct(_))) => {
                    (self.b.ins().stack_addr(types::I64, slot, 0), ty)
                }
                Some(Local::Object(variable, ty @ Ty::Struct(_))) => (self.b.use_var(variable), ty),
                _ => return Ok(vec![]),
            };
            let Some(Type::Struct(class)) = rest_list_type(rest, name) else {
                return Ok(vec![]);
            };
            let reserve = format!("{class}__reserve");
            if find(program, &reserve).is_none() {
                return Ok(vec![]);
            }
            plans.push((name.clone(), *most, object, ty, reserve));
        }
        let i = self.b.use_var(counter);
        let last = self.expr(end)?;
        let last = self.convert(last, Ty::I64, end.span())?;
        let turns = self.b.ins().isub(last, i);
        let zero = self.int(0);
        let positive = self.b.ins().icmp_imm_s(IntCC::SignedGreaterThan, turns, 0);
        let turns = self.b.ins().select(positive, turns, zero);
        let limit = self.int(RESERVE_LIMIT);
        let small = self.b.ins().icmp(IntCC::SignedLessThan, turns, limit);
        let turns = self.b.ins().select(small, turns, limit);
        let mut names = vec![];
        for (name, most, object, ty, reserve) in plans {
            let body = self.load(Ty::I64, object, 0).v;
            let count = self.load(Ty::I64, body, COUNT).v;
            let more = self.b.ins().imul_imm_s(turns, most);
            let need = self.b.ins().iadd(count, more);
            self.call(
                Unit::Program,
                &reserve,
                &[
                    Val { v: object, ty },
                    Val {
                        v: need,
                        ty: Ty::I64,
                    },
                ],
                condition.span(),
            )?;
            let p = Pushed {
                body: self.b.declare_var(types::I64),
                items: self.b.declare_var(types::I64),
                count: self.b.declare_var(types::I64),
                room: self.b.declare_var(types::I64),
            };
            let body = self.load(Ty::I64, object, 0).v;
            self.b.def_var(p.body, body);
            self.reload_push(p);
            self.pushes.insert(name.clone(), p);
            names.push(name);
        }
        Ok(names)
    }

    /// After the loop: the lengths back to memory.
    pub(super) fn finish_pushes(&mut self, names: &[String]) {
        for name in names {
            if let Some(p) = self.pushes.remove(name) {
                let body = self.b.use_var(p.body);
                let count = self.b.use_var(p.count);
                self.b.ins().store(flags(), count, body, COUNT);
            }
        }
    }
}

/// The type of the list a push statement names.
fn rest_list_type(body: &[HirStmt], name: &str) -> Option<Type> {
    let mut found = None;
    walk(body, &mut |e| {
        if let HirExpr::Call { args, .. } = e {
            if let Some(HirExpr::Identifier(n, ty @ Type::Struct(_), _)) = args.first() {
                if n == name {
                    found = Some(ty.clone());
                }
            }
        }
    });
    found
}
