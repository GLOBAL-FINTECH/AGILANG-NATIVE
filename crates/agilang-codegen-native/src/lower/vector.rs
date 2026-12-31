//! Loops that treat every element alike run on four elements at a time.
//!
//! while i < end:
//!     a[i + p] = a[i + p] + k * b[i + q]
//!     i += 1
//!
//! The four are computed exactly as one by one, so results keep all their
//! bits. Sums over a list stay as they are: another order would change them.

use super::*;

/// The loop, once it is known to fit.
struct Plan<'a> {
    counter: &'a str,
    end: &'a HirExpr,
    steps: Vec<Step<'a>>,
}

enum Step<'a> {
    Let(&'a str, &'a HirExpr),
    Store(Place<'a>, &'a HirExpr),
}

/// `list[index]` or `pointer[index]`, where the index grows by 1 each time.
#[derive(Clone, Copy)]
struct Place<'a> {
    object: &'a str,
    list: bool,
    index: &'a HirExpr,
}

#[derive(Default)]
struct Names<'a> {
    counter: &'a str,
    /// Variables that the loop makes.
    inside: HashSet<&'a str>,
}

fn is_f64_pointer(ty: &Type) -> bool {
    matches!(ty, Type::Pointer(inner) if **inner == Type::F64)
}

fn place<'a>(expr: &'a HirExpr, names: &Names<'a>) -> Option<Place<'a>> {
    let HirExpr::Index { object, index, .. } = expr else {
        return None;
    };
    let HirExpr::Identifier(name, ty, _) = object.as_ref() else {
        return None;
    };
    let list = is_numeric_list(ty);
    let fits = (list || is_f64_pointer(ty)) && !names.inside.contains(name.as_str());
    (fits && grows(index, names)).then_some(Place {
        object: name,
        list,
        index,
    })
}

/// The counter plus or minus things that stay the same.
fn grows(expr: &HirExpr, names: &Names) -> bool {
    match expr {
        HirExpr::Identifier(name, ..) => name == names.counter,
        HirExpr::Binary {
            left, op, right, ..
        } => match op {
            HirBinaryOp::Add => {
                grows(left, names) && stays(right, names)
                    || stays(left, names) && grows(right, names)
            }
            HirBinaryOp::Subtract => grows(left, names) && stays(right, names),
            _ => false,
        },
        _ => false,
    }
}

/// Whole numbers that the loop does not change and that cannot fail.
fn stays(expr: &HirExpr, names: &Names) -> bool {
    match expr {
        HirExpr::Integer(..) => true,
        HirExpr::Identifier(name, ty, _) => {
            *ty == Type::I64 && name != names.counter && !names.inside.contains(name.as_str())
        }
        HirExpr::Binary {
            left, op, right, ..
        } => {
            let simple = matches!(
                op,
                HirBinaryOp::Add | HirBinaryOp::Subtract | HirBinaryOp::Multiply
            );
            simple && *expr.ty() == Type::I64 && stays(left, names) && stays(right, names)
        }
        _ => false,
    }
}

/// Whether four values of the expression can be computed at once.
fn fits(expr: &HirExpr, names: &Names) -> bool {
    match expr {
        HirExpr::Float(..) => true,
        HirExpr::Identifier(name, ty, _) => {
            *ty == Type::F64 && (name != names.counter || names.inside.contains(name.as_str()))
        }
        HirExpr::Index { .. } => place(expr, names).is_some(),
        HirExpr::Binary {
            left, op, right, ..
        } => {
            let simple = matches!(
                op,
                HirBinaryOp::Add
                    | HirBinaryOp::Subtract
                    | HirBinaryOp::Multiply
                    | HirBinaryOp::Divide
            );
            simple && fits(left, names) && fits(right, names)
        }
        HirExpr::Call { callee, args, .. } => {
            matches!(callee_name(callee), "sqrt" | "abs")
                && args.len() == 1
                && fits(&args[0], names)
        }
        _ => false,
    }
}

fn plan<'a>(condition: &'a HirExpr, body: &'a [HirStmt]) -> Option<Plan<'a>> {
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
    let (last, body) = body.split_last()?;
    let is_step = matches!(last, HirStmt::Assign {
        target: HirExpr::Identifier(name, ..),
        value: HirExpr::Binary { left, op: HirBinaryOp::Add, right, .. },
        ..
    } if name == counter
        && matches!(left.as_ref(), HirExpr::Identifier(name, ..) if name == counter)
        && matches!(right.as_ref(), HirExpr::Integer(1, ..)));
    if !is_step || body.is_empty() || body.len() > 8 {
        return None;
    }
    let mut names = Names {
        counter,
        ..Names::default()
    };
    if !stays(end, &names) {
        return None;
    }
    let mut steps = vec![];
    for stmt in body {
        match stmt {
            HirStmt::Let {
                name,
                ty: Type::F64,
                value,
                ..
            } if fits(value, &names) && name != counter => {
                names.inside.insert(name);
                steps.push(Step::Let(name, value));
            }
            HirStmt::Assign { target, value, .. } if fits(value, &names) => {
                steps.push(Step::Store(place(target, &names)?, value));
            }
            _ => return None,
        }
    }
    let stores = steps.iter().any(|s| matches!(s, Step::Store(..)));
    stores.then_some(Plan {
        counter,
        end,
        steps,
    })
}

fn places<'a>(expr: &'a HirExpr, names: &Names<'a>, found: &mut Vec<Place<'a>>) {
    if let Some(place) = place(expr, names) {
        found.push(place);
        return;
    }
    match expr {
        HirExpr::Binary { left, right, .. } => {
            places(left, names, found);
            places(right, names, found);
        }
        HirExpr::Call { args, .. } => args.iter().for_each(|a| places(a, names, found)),
        _ => {}
    }
}

/// Address of the element of the first round, for each place of the source.
type Starts<'a> = Vec<(*const HirExpr, Value)>;

impl<'a> Lowering<'_, '_, 'a> {
    /// Runs as many rounds as possible four at a time; the plain loop that
    /// follows does the rest, or everything if the lists do not allow it.
    pub(super) fn vector_loop(&mut self, condition: &'a HirExpr, body: &'a [HirStmt]) -> Res<()> {
        let Some(plan) = plan(condition, body) else {
            return Ok(());
        };
        let Some(Local::Scalar(counter, Ty::I64)) = self.local(plan.counter) else {
            return Ok(());
        };
        let names = Names {
            counter: plan.counter,
            ..Names::default()
        };
        let mut all: Vec<(Place<'a>, bool)> = vec![];
        for step in &plan.steps {
            let (value, target) = match step {
                Step::Let(_, value) => (value, None),
                Step::Store(place, value) => (value, Some(*place)),
            };
            let mut found = vec![];
            places(value, &names, &mut found);
            all.extend(found.into_iter().map(|p| (p, false)));
            all.extend(target.map(|p| (p, true)));
        }
        let known = all.iter().all(|(p, _)| {
            matches!(
                (self.local(p.object), p.list),
                (
                    Some(Local::Memory(_, Ty::List) | Local::Object(_, Ty::List)),
                    true
                ) | (Some(Local::Scalar(_, Ty::Pointer)), false)
            )
        });
        if !known || all.len() > 12 {
            return Ok(());
        }

        let plain = self.b.create_block();
        let i = self.b.use_var(counter);
        let end = self.expr(plan.end)?.v;
        let count = self.b.ins().isub(end, i);
        let many = self.b.ins().icmp(IntCC::SignedLessThan, i, end);
        self.go_on(many, plain);
        let many = self
            .b
            .ins()
            .icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, count, 8);
        self.go_on(many, plain);
        let bytes = self.b.ins().ishl_imm_u(count, 3);
        let mut starts: Starts = vec![];
        let mut written: Vec<Value> = vec![];
        let mut read: Vec<Value> = vec![];
        for (place, write) in &all {
            let index = self.expr(place.index)?.v;
            let data = if place.list {
                let (data, length) = self.list_parts(place.object);
                // The first and the last element are inside.
                let good = self
                    .b
                    .ins()
                    .icmp(IntCC::UnsignedLessThanOrEqual, index, length);
                self.go_on(good, plain);
                let room = self.b.ins().isub(length, index);
                let good = self
                    .b
                    .ins()
                    .icmp(IntCC::UnsignedLessThanOrEqual, count, room);
                self.go_on(good, plain);
                data
            } else {
                match self.local(place.object) {
                    Some(Local::Scalar(variable, _)) => self.b.use_var(variable),
                    _ => unreachable!(),
                }
            };
            let offset = self.b.ins().ishl_imm_u(index, 3);
            let start = self.b.ins().iadd(data, offset);
            starts.push((std::ptr::from_ref(place.index), start));
            if *write {
                written.push(start);
            } else {
                read.push(start);
            }
        }
        // What is written must be read in the same round or not at all.
        for (at, &target) in written.iter().enumerate() {
            for &other in written[..at].iter().chain(&read) {
                if target == other {
                    continue;
                }
                let same = self.b.ins().icmp(IntCC::Equal, target, other);
                let distance = self.b.ins().isub(target, other);
                let distance = self.b.ins().iabs(distance);
                let far = self
                    .b
                    .ins()
                    .icmp(IntCC::UnsignedGreaterThanOrEqual, distance, bytes);
                let good = self.b.ins().bor(same, far);
                self.go_on(good, plain);
            }
        }

        let whole = self.b.ins().band_imm_s(count, !3);
        let size = self.b.ins().ishl_imm_u(whole, 3);
        // Values that stay the same are computed once, before the loop.
        let mut fixed: HashMap<*const HirExpr, Value> = HashMap::new();
        let mut inside = HashSet::new();
        for step in &plan.steps {
            let (Step::Let(_, value) | Step::Store(_, value)) = step;
            self.fixed_values(value, &inside, &mut fixed)?;
            if let Step::Let(name, _) = step {
                inside.insert(*name);
            }
        }
        let zero = self.int(0);
        self.counted(zero, size, 32, vec![], |this, at, _| {
            let mut made: HashMap<&str, [Value; 2]> = HashMap::new();
            for step in &plan.steps {
                match step {
                    Step::Let(name, value) => {
                        let value = this.four(value, at, &starts, &fixed, &made);
                        made.insert(name, value);
                    }
                    Step::Store(place, value) => {
                        let value = this.four(value, at, &starts, &fixed, &made);
                        let start = start_of(&starts, place.index);
                        let address = this.b.ins().iadd(start, at);
                        this.b.ins().store(loose(), value[0], address, 0);
                        this.b.ins().store(loose(), value[1], address, 16);
                    }
                }
            }
            vec![]
        });
        let next = self.b.ins().iadd(i, whole);
        self.b.def_var(counter, next);
        self.b.ins().jump(plain, &[]);
        self.b.switch_to_block(plain);
        Ok(())
    }

    pub(super) fn go_on(&mut self, good: Value, otherwise: Block) {
        let next = self.b.create_block();
        self.b.ins().brif(good, next, &[], otherwise, &[]);
        self.b.switch_to_block(next);
    }

    fn fixed_values(
        &mut self,
        expr: &'a HirExpr,
        inside: &HashSet<&str>,
        fixed: &mut HashMap<*const HirExpr, Value>,
    ) -> Res<()> {
        match expr {
            HirExpr::Binary { left, right, .. } => {
                self.fixed_values(left, inside, fixed)?;
                self.fixed_values(right, inside, fixed)?;
            }
            HirExpr::Call { args, .. } => self.fixed_values(&args[0], inside, fixed)?,
            HirExpr::Index { .. } => {}
            HirExpr::Identifier(name, ..) if inside.contains(name.as_str()) => {}
            _ => {
                let value = self.expr(expr)?;
                let value = self.convert(value, Ty::F64, expr.span())?;
                let wide = self.b.ins().splat(types::F64X2, value);
                fixed.insert(expr, wide);
            }
        }
        Ok(())
    }

    fn four(
        &mut self,
        expr: &'a HirExpr,
        at: Value,
        starts: &Starts,
        fixed: &HashMap<*const HirExpr, Value>,
        made: &HashMap<&str, [Value; 2]>,
    ) -> [Value; 2] {
        match expr {
            HirExpr::Index { index, .. } => {
                let start = start_of(starts, index);
                let address = self.b.ins().iadd(start, at);
                [0, 16].map(|place| self.b.ins().load(types::F64X2, loose(), address, place))
            }
            HirExpr::Binary {
                left, op, right, ..
            } => {
                let a = self.four(left, at, starts, fixed, made);
                let b = self.four(right, at, starts, fixed, made);
                [0, 1].map(|i| match op {
                    HirBinaryOp::Add => self.b.ins().fadd(a[i], b[i]),
                    HirBinaryOp::Subtract => self.b.ins().fsub(a[i], b[i]),
                    HirBinaryOp::Multiply => self.b.ins().fmul(a[i], b[i]),
                    _ => self.b.ins().fdiv(a[i], b[i]),
                })
            }
            HirExpr::Call { callee, args, .. } => {
                let x = self.four(&args[0], at, starts, fixed, made);
                let root = callee_name(callee) == "sqrt";
                x.map(|x| match root {
                    true => self.b.ins().sqrt(x),
                    false => self.b.ins().fabs(x),
                })
            }
            _ => match fixed.get(&std::ptr::from_ref(expr)) {
                Some(&value) => [value; 2],
                None => match expr {
                    HirExpr::Identifier(name, ..) => made[name.as_str()],
                    _ => unreachable!("not in the plan"),
                },
            },
        }
    }
}

fn start_of(starts: &Starts, index: &HirExpr) -> Value {
    let wanted = std::ptr::from_ref(index);
    starts.iter().find(|(place, _)| *place == wanted).unwrap().1
}

/// Whether the condition can be computed twice at no risk and little cost.
pub(super) fn is_simple(expr: &HirExpr) -> bool {
    match expr {
        HirExpr::Identifier(..) | HirExpr::Integer(..) | HirExpr::Float(..) | HirExpr::Bool(..) => {
            true
        }
        HirExpr::Binary { left, right, .. } => is_simple(left) && is_simple(right),
        _ => false,
    }
}

/// Lists that keep their place and length after they are made, and so can
/// stay in registers.
pub(super) fn steady_lists(function: &HirFunction) -> HashSet<&str> {
    let mut made: HashMap<&str, usize> = HashMap::new();
    let mut changed: HashSet<&str> = HashSet::new();
    for (i, param) in function.params.iter().enumerate() {
        if i > 0 || !function.is_method() {
            made.insert(&param.name, 1);
        }
    }
    names_in(&function.body, &mut made, &mut changed);
    walk(&function.body, &mut |e| {
        if let HirExpr::Call { callee, args, .. } = e {
            let name = callee_name(callee);
            if name == "append" || name.starts_with('@') {
                for arg in args {
                    if let HirExpr::Identifier(name, ..) = arg {
                        changed.insert(name);
                    }
                }
            }
        }
    });
    made.into_iter()
        .filter(|(name, count)| *count == 1 && !changed.contains(name))
        .map(|(name, _)| name)
        .collect()
}

fn names_in<'a>(
    body: &'a [HirStmt],
    made: &mut HashMap<&'a str, usize>,
    changed: &mut HashSet<&'a str>,
) {
    for stmt in body {
        match stmt {
            HirStmt::Let { name, .. } => *made.entry(name).or_default() += 1,
            HirStmt::Assign {
                target: HirExpr::Identifier(name, ..),
                ..
            } => {
                changed.insert(name);
            }
            HirStmt::If {
                then_body,
                else_body,
                ..
            } => {
                names_in(then_body, made, changed);
                names_in(else_body, made, changed);
            }
            HirStmt::Match { arms, .. } => {
                for arm in arms {
                    names_in(&arm.body, made, changed);
                }
            }
            HirStmt::While { body, .. } => names_in(body, made, changed),
            HirStmt::ForIn {
                key_name,
                value_name,
                body,
                ..
            } => {
                *made.entry(key_name).or_default() += 2;
                if let Some(name) = value_name {
                    *made.entry(name).or_default() += 2;
                }
                names_in(body, made, changed);
            }
            _ => {}
        }
    }
}

/// Steady lists of which the function only wants numbers and the length. They
/// need no copy of their own.
pub(super) fn only_read<'a>(
    function: &'a HirFunction,
    steady: &HashSet<&'a str>,
) -> HashSet<&'a str> {
    let mut uses: HashMap<&str, i64> = HashMap::new();
    walk(&function.body, &mut |e| match e {
        HirExpr::Identifier(name, ..) => *uses.entry(name).or_default() += 1,
        HirExpr::Index { object, .. } => {
            if let HirExpr::Identifier(name, ..) = object.as_ref() {
                *uses.entry(name).or_default() -= 1;
            }
        }
        HirExpr::Call { callee, args, .. } if callee_name(callee) == "len" => {
            if let [HirExpr::Identifier(name, ..)] = args.as_slice() {
                *uses.entry(name).or_default() -= 1;
            }
        }
        _ => {}
    });
    let read = |name: &&&str| uses.get(**name).copied().unwrap_or(0) == 0;
    steady.iter().filter(read).copied().collect()
}

/// A function small enough to place in its callers: numbers and pointers
/// only, branches but no loops, no calls but the vector routines and a
/// few others that are generated in place, no lists, text or allocation.
/// The variable a place is reached from, through indexes and fields.
fn place_root(e: &HirExpr) -> Option<&HirExpr> {
    match e {
        HirExpr::Identifier(..) => Some(e),
        HirExpr::Index { object, .. } | HirExpr::MemberAccess { object, .. } => place_root(object),
        _ => None,
    }
}

/// Whether the place is memory behind a pointer (not a list or a struct
/// value of the caller).
fn behind_pointer(e: &HirExpr) -> bool {
    matches!(
        place_root(e),
        Some(HirExpr::Identifier(_, Type::Pointer(_), _))
    )
}

/// `calls` says whether a call may stay in a placed body: one that makes no
/// memory, so the caller's memory is released as before.
pub(super) fn small_leaf(function: &HirFunction, calls: &dyn Fn(&str) -> bool) -> bool {
    if function.is_method() {
        return false;
    }
    let mut size = 0;
    let mut plain = true;
    let mut statements = 0;
    fn count(body: &[HirStmt], statements: &mut usize, plain: &mut bool) {
        for stmt in body {
            *statements += 1;
            match stmt {
                HirStmt::If {
                    then_body,
                    else_body,
                    ..
                } => {
                    count(then_body, statements, plain);
                    count(else_body, statements, plain);
                }
                // Placed in a caller a loop ran slower (measured), so
                // functions with loops stay calls.
                HirStmt::While { .. } => *plain = false,
                HirStmt::Let { .. }
                | HirStmt::Assign { .. }
                | HirStmt::Return { .. }
                | HirStmt::Break { .. }
                | HirStmt::Continue { .. }
                | HirStmt::Expr(..) => {}
                _ => *plain = false,
            }
        }
    }
    count(&function.body, &mut statements, &mut plain);
    walk(&function.body, &mut |e| {
        size += 1;
        plain &= match e {
            HirExpr::Identifier(_, ty, _) => !matches!(ty, Type::String | Type::List(_)),
            HirExpr::Integer(..) | HirExpr::Float(..) | HirExpr::Bool(..) => true,
            HirExpr::Index { .. } | HirExpr::MemberAccess { .. } => behind_pointer(e),
            HirExpr::Binary { ty, left, .. } => *ty != Type::String && *left.ty() != Type::String,
            HirExpr::Call { callee, .. } => {
                let name = callee_name(callee);
                matches!(
                    name,
                    "to_i64"
                        | "to_f64"
                        | "abs"
                        | "sqrt"
                        | "floor"
                        | "vec_dot"
                        | "vec_axpy"
                        | "vec_add"
                ) || (!name.is_empty()
                    && name != function.name
                    && !name.starts_with('@')
                    && calls(name))
            }
            _ => false,
        };
    });
    plain && size <= 120 && statements <= 24
}

/// The value of a function that is one short expression, which can stand in
/// place of a call: `return e`, `let x: T = e` then `return x` (T the result
/// type), or a void function whose body is the one expression `e`. In the
/// runtime, reads and writes of its own state count as short too.
pub(super) fn short(function: &HirFunction, runtime: bool) -> Option<&HirExpr> {
    let value = match function.body.as_slice() {
        [HirStmt::Return {
            value: Some(value), ..
        }] => value,
        [HirStmt::Let {
            name, ty, value, ..
        }, HirStmt::Return {
            value: Some(HirExpr::Identifier(back, ..)),
            ..
        }] if name == back && *ty == function.return_type => value,
        [HirStmt::Expr(value)] if function.return_type == Type::Void => value,
        _ => return None,
    };
    let mut size = 0;
    let mut plain = true;
    walk(&function.body, &mut |e| {
        size += 1;
        plain &= match e {
            HirExpr::Identifier(..)
            | HirExpr::Integer(..)
            | HirExpr::Float(..)
            | HirExpr::Bool(..)
            | HirExpr::Index { .. } => true,
            HirExpr::Binary { ty, left, .. } => *ty != Type::String && *left.ty() != Type::String,
            HirExpr::Call { callee, .. } => {
                let name = callee_name(callee);
                matches!(name, "to_i64" | "to_f64" | "abs" | "sqrt" | "floor" | "len")
                    || (runtime
                        && matches!(
                            name,
                            "rt_state"
                                | "rt_global"
                                | "rt_os"
                                | "hw_read8"
                                | "hw_read16"
                                | "hw_read32"
                                | "hw_read64"
                                | "hw_write8"
                                | "hw_write16"
                                | "hw_write32"
                                | "hw_write64"
                        ))
            }
            _ => false,
        };
    });
    (plain && size <= 16 && !function.is_method()).then_some(value)
}
