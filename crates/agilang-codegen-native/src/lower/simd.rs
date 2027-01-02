//! Loops that do the same to the next elements of lists or memory run on 16
//! bytes at a time (SSE2 on x86-64, NEON on ARM64: 2 to 16 elements), four
//! vectors a turn, for every type of number:
//!
//! ```text
//! for i in range(n):                 while i < n:
//!     out[i] = a[i] * k + b[i]           buf[i] = (i * 31 + 7) & 255
//!                                         i += 1
//! for i in range(n):
//!     total += xs[i]                 (whole numbers: any order gives the same)
//! ```
//!
//! What each element gets is exactly what the loop one by one gives it:
//!
//! - Decimals are computed in their own type, with the same operations in the
//!   same order (`+ - * /`, `sqrt`, `abs`; no fused multiply-add). Decimal
//!   sums stay one by one, because another order changes them.
//! - Whole numbers are computed in the width of the elements. That keeps the
//!   bits only for operations whose low bits depend on low bits alone (`+ - *
//!   & | ^`, `<<` by a constant), so the loop must use only those, with every
//!   step at least as wide as the elements. Comparisons, division and `>>`
//!   stay one by one.
//! - Before the vectors run: each list place is inside its list for every
//!   turn (a negative or wrong index leaves the whole loop to the plain one,
//!   which fails where it always did), and a place that is written does not
//!   overlap another place (unless it is the same place), so no turn sees
//!   what a later turn writes. Memory is read and written unaligned, and only
//!   the elements the plain loop would touch: whole groups of elements run as
//!   vectors, the rest one by one.
//!
//! The lists are pointers (`ptr<T>`), lists of numbers (`[1.0, 2.0]`, kept
//! as decimals) and the prelude's `List<T>` (its `place` method made in
//! place). `AGILANG_NO_SIMD=1` turns this off, to compare;
//! `AGILANG_SIMD_REPORT=1` lists the loops that run on vectors.

use super::*;

/// Vectors a turn: four keep more operations in flight (a 600 x 600
/// matrix product about 5% faster than with two).
const UNROLL: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Lane {
    F64,
    F32,
    I64,
    I32,
    I16,
    I8,
}

impl Lane {
    fn of(ty: &Type) -> Option<Lane> {
        Some(match ty {
            Type::F64 => Lane::F64,
            Type::F32 => Lane::F32,
            Type::I64
            | Type::U64
            | Type::UIntPtr
            | Type::PhysAddr
            | Type::VirtAddr
            | Type::Handle(_) => Lane::I64,
            Type::I32 | Type::U32 => Lane::I32,
            Type::I16 | Type::U16 => Lane::I16,
            Type::I8 | Type::U8 => Lane::I8,
            _ => return None,
        })
    }
    fn float(self) -> bool {
        matches!(self, Lane::F64 | Lane::F32)
    }
    fn bytes(self) -> i64 {
        match self {
            Lane::F64 | Lane::I64 => 8,
            Lane::F32 | Lane::I32 => 4,
            Lane::I16 => 2,
            Lane::I8 => 1,
        }
    }
    fn count(self) -> i64 {
        16 / self.bytes()
    }
    fn vector(self) -> ir::Type {
        match self {
            Lane::F64 => types::F64X2,
            Lane::F32 => types::F32X4,
            Lane::I64 => types::I64X2,
            Lane::I32 => types::I32X4,
            Lane::I16 => types::I16X8,
            Lane::I8 => types::I8X16,
        }
    }
    fn ty(self) -> Ty {
        match self {
            Lane::F64 => Ty::F64,
            Lane::F32 => Ty::F32,
            Lane::I64 => Ty::I64,
            Lane::I32 => Ty::I32,
            Lane::I16 => Ty::I16,
            Lane::I8 => Ty::I8,
        }
    }
}

/// Width in bytes of a whole-number type, or 0.
fn int_bytes(ty: &Type) -> i64 {
    match ty {
        Type::I64
        | Type::U64
        | Type::UIntPtr
        | Type::PhysAddr
        | Type::VirtAddr
        | Type::Handle(_) => 8,
        Type::I32 | Type::U32 => 4,
        Type::I16 | Type::U16 => 2,
        Type::I8 | Type::U8 => 1,
        _ => 0,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Pointer,
    /// A list of numbers kept as decimals (Ty::List).
    Numbers,
    /// The prelude's List<T>.
    Class,
}

#[derive(Clone, Copy)]
struct Place<'a> {
    kind: Kind,
    object: &'a str,
    index: &'a HirExpr,
}

enum Step<'a> {
    Let(&'a str, &'a HirExpr),
    Store(&'a HirExpr, &'a HirExpr),
    Sum(&'a str, &'a HirExpr),
}

struct Plan<'a> {
    counter: &'a str,
    /// The name the body uses for the counter (`j` of `for j in range`).
    index: &'a str,
    end: &'a HirExpr,
    lane: Lane,
    steps: Vec<Step<'a>>,
}

struct Scan<'a, 'p> {
    program: &'p HirProgram,
    counter: &'a str,
    index: &'a str,
    inside: HashSet<&'a str>,
    sums: HashSet<&'a str>,
    lane: Option<Lane>,
}

impl<'a> Scan<'a, '_> {
    /// `x[i]` as a place, with the type of its elements.
    fn place(&self, expr: &'a HirExpr) -> Option<(Place<'a>, Type)> {
        let HirExpr::Index { object, index, .. } = expr else {
            return None;
        };
        let found = match object.as_ref() {
            HirExpr::Identifier(name, Type::Pointer(inner), _) => Some((
                Place {
                    kind: Kind::Pointer,
                    object: name,
                    index,
                },
                (**inner).clone(),
            )),
            HirExpr::Identifier(name, Type::List(inner), _) if **inner == Type::F64 => Some((
                Place {
                    kind: Kind::Numbers,
                    object: name,
                    index,
                },
                Type::F64,
            )),
            // list.place(i)[0]
            HirExpr::Call {
                callee,
                args,
                ty: Type::Pointer(inner),
                ..
            } if matches!(index.as_ref(), HirExpr::Integer(0, ..)) && args.len() == 2 => {
                let name = callee_name(callee);
                let function = find(self.program, name)?;
                let HirExpr::Identifier(list, Type::Struct(_), _) = &args[0] else {
                    return None;
                };
                (super::lists::is_prelude_place(function)).then(|| {
                    (
                        Place {
                            kind: Kind::Class,
                            object: list,
                            index: &args[1],
                        },
                        (**inner).clone(),
                    )
                })
            }
            _ => None,
        }?;
        let names = [found.0.object];
        let fine = !self.inside.contains(names[0])
            && names[0] != self.counter
            && names[0] != self.index
            && self.grows(found.0.index);
        fine.then_some(found)
    }

    /// The counter, plus or minus whole numbers that stay the same.
    fn grows(&self, expr: &HirExpr) -> bool {
        match expr {
            HirExpr::Identifier(name, ..) => name == self.index,
            HirExpr::Binary {
                left, op, right, ..
            } => match op {
                HirBinaryOp::Add => {
                    self.grows(left) && self.stays_int(right)
                        || self.stays_int(left) && self.grows(right)
                }
                HirBinaryOp::Subtract => self.grows(left) && self.stays_int(right),
                _ => false,
            },
            _ => false,
        }
    }

    fn outside(&self, name: &str) -> bool {
        name != self.counter
            && name != self.index
            && !self.inside.contains(name)
            && !self.sums.contains(name)
    }

    /// A whole number of type i64 that no turn changes and that cannot fail.
    fn stays_int(&self, expr: &HirExpr) -> bool {
        match expr {
            HirExpr::Integer(..) => true,
            HirExpr::Identifier(name, ty, _) => *ty == Type::I64 && self.outside(name),
            HirExpr::Binary {
                left,
                op,
                right,
                ty,
                ..
            } => {
                matches!(
                    op,
                    HirBinaryOp::Add | HirBinaryOp::Subtract | HirBinaryOp::Multiply
                ) && *ty == Type::I64
                    && self.stays_int(left)
                    && self.stays_int(right)
            }
            _ => false,
        }
    }

    /// Computed once before the loop: no counter, place or value of a turn.
    fn stays(&self, expr: &HirExpr) -> bool {
        match expr {
            HirExpr::Integer(..) | HirExpr::Float(..) => true,
            HirExpr::Identifier(name, ty, _) => {
                self.outside(name) && (int_bytes(ty) > 0 || matches!(ty, Type::F64 | Type::F32))
            }
            HirExpr::Binary {
                left,
                op,
                right,
                ty,
                ..
            } => {
                let ok = match op {
                    HirBinaryOp::Add | HirBinaryOp::Subtract | HirBinaryOp::Multiply => true,
                    // Decimals do not stop the program when divided by 0.
                    HirBinaryOp::Divide => matches!(ty, Type::F64 | Type::F32),
                    HirBinaryOp::BitAnd | HirBinaryOp::BitOr | HirBinaryOp::BitXor => true,
                    _ => false,
                };
                ok && self.stays(left) && self.stays(right)
            }
            _ => false,
        }
    }

    /// Whether lanes of `lane` give each element what the plain loop gives.
    fn fits(&self, expr: &'a HirExpr, lane: Lane) -> bool {
        if self.stays(expr) {
            return if lane.float() {
                Lane::of(expr.ty()) == Some(lane) || matches!(expr, HirExpr::Integer(..))
            } else {
                int_bytes(expr.ty()) > 0
            };
        }
        match expr {
            HirExpr::Identifier(name, ty, _) => {
                if name == self.index {
                    !lane.float()
                } else if self.inside.contains(name.as_str()) {
                    if lane.float() {
                        Lane::of(ty) == Some(lane)
                    } else {
                        int_bytes(ty) >= lane.bytes()
                    }
                } else {
                    false
                }
            }
            HirExpr::Index { .. } => {
                matches!(self.place(expr), Some((_, ty)) if Lane::of(&ty) == Some(lane))
            }
            HirExpr::Binary {
                left,
                op,
                right,
                ty,
                ..
            } => {
                if lane.float() {
                    Lane::of(ty) == Some(lane)
                        && matches!(
                            op,
                            HirBinaryOp::Add
                                | HirBinaryOp::Subtract
                                | HirBinaryOp::Multiply
                                | HirBinaryOp::Divide
                        )
                        && self.fits(left, lane)
                        && self.fits(right, lane)
                } else {
                    let wide = int_bytes(ty) >= lane.bytes();
                    let op_fits = match op {
                        HirBinaryOp::Add
                        | HirBinaryOp::Subtract
                        | HirBinaryOp::BitAnd
                        | HirBinaryOp::BitOr
                        | HirBinaryOp::BitXor => true,
                        // x86 has no byte multiplication: only by constants
                        // that become shifts.
                        HirBinaryOp::Multiply => lane != Lane::I8 || shift_form(right).is_some(),
                        HirBinaryOp::ShiftLeft => matches!(right.as_ref(),
                            HirExpr::Integer(n, ..) if *n >= 0 && *n < lane.bytes() * 8),
                        _ => false,
                    };
                    let right_fits = match op {
                        HirBinaryOp::ShiftLeft => true,
                        _ => self.fits(right, lane),
                    };
                    wide && op_fits && self.fits(left, lane) && right_fits
                }
            }
            HirExpr::Call {
                callee, args, ty, ..
            } => {
                lane.float()
                    && Lane::of(ty) == Some(lane)
                    && matches!(callee_name(callee), "sqrt" | "abs")
                    && args.len() == 1
                    && self.fits(&args[0], lane)
            }
            _ => false,
        }
    }

    /// Every place in the expression.
    fn places(&self, expr: &'a HirExpr, found: &mut Vec<Place<'a>>) {
        if let Some((place, _)) = self.place(expr) {
            found.push(place);
            return;
        }
        match expr {
            HirExpr::Binary { left, right, .. } => {
                self.places(left, found);
                self.places(right, found);
            }
            HirExpr::Call { args, .. } => args.iter().for_each(|a| self.places(a, found)),
            _ => {}
        }
    }
}

/// n = 2^k + 1 or 2^k - 1 (k >= 1), or a power of two.
fn shift_form(expr: &HirExpr) -> Option<(u32, i64)> {
    let HirExpr::Integer(n, ..) = expr else {
        return None;
    };
    let n = *n;
    if n > 0 && n & (n - 1) == 0 {
        return Some((n.trailing_zeros(), 0));
    }
    let up = n.wrapping_sub(1);
    if n > 2 && up & (up - 1) == 0 {
        return Some((up.trailing_zeros(), 1));
    }
    let down = n.wrapping_add(1);
    if n > 2 && down & (down - 1) == 0 {
        return Some((down.trailing_zeros(), -1));
    }
    None
}

fn mentions(body: &[HirStmt], name: &str) -> bool {
    let mut found = false;
    walk(body, &mut |e| {
        if matches!(e, HirExpr::Identifier(n, ..) if n == name) {
            found = true;
        }
    });
    found
        || body.iter().any(|s| match s {
            HirStmt::Assign {
                target: HirExpr::Identifier(n, ..),
                ..
            } => n == name,
            HirStmt::Let { name: n, .. } => n == name,
            _ => false,
        })
}

fn plan<'a>(program: &HirProgram, condition: &'a HirExpr, body: &'a [HirStmt]) -> Option<Plan<'a>> {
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
    // for j in range(...): let j = at; at = at + 1; body
    let (index, rest): (&str, &[HirStmt]) = match body {
        [HirStmt::Let {
            name,
            ty: Type::I64,
            value: HirExpr::Identifier(from, ..),
            ..
        }, step, rest @ ..]
            if from == counter && is_step(step) && !mentions(rest, counter) =>
        {
            (name, rest)
        }
        [rest @ .., last] if is_step(last) => (counter, rest),
        _ => return None,
    };
    if rest.is_empty()
        || rest.len() > 8
        || (index != counter.as_str() && mentions_assign(rest, index))
    {
        return None;
    }
    let mut scan = Scan {
        program,
        counter,
        index,
        inside: HashSet::new(),
        sums: HashSet::new(),
        lane: None,
    };
    if !scan.stays_int(end) {
        return None;
    }
    // The lane: the element type of the places, or i64 for sums alone.
    let mut lane: Option<Lane> = None;
    for stmt in rest {
        if let HirStmt::Assign { target, .. } = stmt {
            if let Some((_, ty)) = scan.place(target) {
                let this = Lane::of(&ty)?;
                if lane.is_some_and(|l| l != this) {
                    return None;
                }
                lane = Some(this);
            }
        }
    }
    // Sums: `total = total + e` with a whole number of 8 bytes.
    for stmt in rest {
        if let HirStmt::Assign {
            target: HirExpr::Identifier(name, ty, _),
            value:
                HirExpr::Binary {
                    left,
                    op: HirBinaryOp::Add,
                    ..
                },
            ..
        } = stmt
        {
            if matches!(left.as_ref(), HirExpr::Identifier(n, ..) if n == name)
                && matches!(
                    ty,
                    Type::I64
                        | Type::U64
                        | Type::UIntPtr
                        | Type::PhysAddr
                        | Type::VirtAddr
                        | Type::Handle(_)
                )
                && name != counter
                && name != index
            {
                if lane.is_some_and(|l| l != Lane::I64) {
                    return None;
                }
                lane = Some(Lane::I64);
                scan.sums.insert(name);
            }
        }
    }
    let lane = lane?;
    scan.lane = Some(lane);
    let mut steps = vec![];
    for stmt in rest {
        match stmt {
            HirStmt::Let {
                name, ty, value, ..
            } if scan.fits(value, lane)
                && scan.outside(name)
                && if lane.float() {
                    Lane::of(ty) == Some(lane)
                } else {
                    int_bytes(ty) >= lane.bytes()
                } =>
            {
                scan.inside.insert(name);
                steps.push(Step::Let(name, value));
            }
            HirStmt::Assign {
                target: HirExpr::Identifier(name, ..),
                value: HirExpr::Binary { right, .. },
                ..
            } if scan.sums.contains(name.as_str()) => {
                if !scan.fits(right, lane) {
                    return None;
                }
                steps.push(Step::Sum(name, right));
            }
            HirStmt::Assign { target, value, .. }
                if scan.place(target).is_some() && scan.fits(value, lane) =>
            {
                steps.push(Step::Store(target, value));
            }
            _ => return None,
        }
    }
    // A sum's total is read nowhere else in the loop: not in a value, and
    // not in the added part of a sum.
    for name in &scan.sums {
        let mut uses = 0;
        for step in &steps {
            let (Step::Let(_, v) | Step::Store(_, v) | Step::Sum(_, v)) = step;
            walk_expr(v, &mut |e| {
                if matches!(e, HirExpr::Identifier(n, ..) if n == name) {
                    uses += 1;
                }
            });
            if let Step::Store(target, _) = step {
                walk_expr(target, &mut |e| {
                    if matches!(e, HirExpr::Identifier(n, ..) if n == name) {
                        uses += 1;
                    }
                });
            }
        }
        if uses != 0 {
            return None;
        }
    }
    Some(Plan {
        counter,
        index,
        end,
        lane,
        steps,
    })
}

fn mentions_assign(body: &[HirStmt], name: &str) -> bool {
    body.iter().any(|s| match s {
        HirStmt::Assign {
            target: HirExpr::Identifier(n, ..),
            ..
        } => n == name,
        HirStmt::Let { name: n, .. } => n == name,
        _ => false,
    })
}

/// The start of each place (the address of its first element this loop
/// touches), by the place's expression.
type Starts = HashMap<*const HirExpr, Value>;
/// Values that stay the same, as vectors.
type Fixed = HashMap<*const HirExpr, Value>;

struct Emit<'a, 'p> {
    plan: &'p Plan<'a>,
    scan: &'p Scan<'a, 'p>,
    starts: Starts,
    fixed: Fixed,
    /// i at the start, as a whole number of 8 bytes.
    first: Value,
    /// [0, 1, 2, ...] for the two vectors of a turn.
    steps: [Value; UNROLL],
}

impl<'a> Lowering<'_, '_, 'a> {
    pub(super) fn simd_loop(&mut self, condition: &'a HirExpr, body: &'a [HirStmt]) -> Res<bool> {
        // Bare targets (the kernel) may not have the vector registers on.
        if self.unit != Unit::Program
            || self.module.target.os.is_bare()
            || std::env::var_os("AGILANG_NO_SIMD").is_some()
        {
            return Ok(false);
        }
        let program = self.module.program;
        let Some(plan) = plan(program, condition, body) else {
            return Ok(false);
        };
        let Some(Local::Scalar(counter, Ty::I64)) = self.local(plan.counter) else {
            return Ok(false);
        };
        let scan = Scan {
            program,
            counter: plan.counter,
            index: plan.index,
            inside: plan
                .steps
                .iter()
                .filter_map(|s| match s {
                    Step::Let(n, _) => Some(*n),
                    _ => None,
                })
                .collect(),
            sums: plan
                .steps
                .iter()
                .filter_map(|s| match s {
                    Step::Sum(n, _) => Some(*n),
                    _ => None,
                })
                .collect(),
            lane: Some(plan.lane),
        };
        // Every place, and whether it is written.
        let mut all: Vec<(&'a HirExpr, Place<'a>, bool)> = vec![];
        for step in &plan.steps {
            let value = match step {
                Step::Let(_, v) | Step::Sum(_, v) => *v,
                Step::Store(target, v) => {
                    let (place, _) = scan.place(target).unwrap();
                    all.push((target, place, true));
                    *v
                }
            };
            let mut found = vec![];
            scan.places(value, &mut found);
            let mut reads: Vec<&'a HirExpr> = vec![];
            collect_reads(&scan, value, &mut reads);
            for (expr, place) in reads.into_iter().zip(found) {
                all.push((expr, place, false));
            }
        }
        if all.len() > 16 {
            return Ok(false);
        }
        // The places' variables must be ones this can read.
        for (_, place, _) in &all {
            let ok = matches!(
                (place.kind, self.local(place.object)),
                (Kind::Pointer, Some(Local::Scalar(_, Ty::Pointer)))
                    | (
                        Kind::Numbers,
                        Some(Local::Memory(_, Ty::List) | Local::Object(_, Ty::List))
                    )
                    | (
                        Kind::Class,
                        Some(Local::Memory(_, Ty::Struct(_)) | Local::Object(_, Ty::Struct(_)))
                    )
            );
            if !ok {
                return Ok(false);
            }
        }
        for name in &scan.sums {
            if !matches!(self.local(name), Some(Local::Scalar(_, Ty::I64 | Ty::U64))) {
                return Ok(false);
            }
        }

        if std::env::var_os("AGILANG_SIMD_REPORT").is_some() {
            let span = condition.span();
            let place = SourceFile::lookup(span.file)
                .map(|f| format!("{}:{}", f.path().display(), f.position(span.start).line))
                .unwrap_or_else(|| format!("byte {}", span.start));
            eprintln!("simd: {} ({place}): {:?} lanes", self.name, plan.lane);
        }
        let lane = plan.lane;
        let size = lane.bytes();
        let group = UNROLL as i64 * lane.count();
        let plain = self.b.create_block();
        let i = self.b.use_var(counter);
        let end = self.expr(plan.end)?.v;
        let count = self.b.ins().isub(end, i);
        let many = self.b.ins().icmp(IntCC::SignedLessThan, i, end);
        self.go_on(many, plain);
        let many = self
            .b
            .ins()
            .icmp_imm_s(IntCC::SignedGreaterThanOrEqual, count, group);
        self.go_on(many, plain);
        let bytes = self.b.ins().imul_imm_s(count, size);
        // The places' first elements, with the body's name for the counter
        // standing for its first value.
        self.scopes.push(HashMap::new());
        if plan.index != plan.counter {
            self.declare(plan.index, Val { v: i, ty: Ty::I64 });
        }
        let mut starts: Starts = HashMap::new();
        let mut written = vec![];
        let mut read = vec![];
        for (expr, place, write) in &all {
            let index = self.expr(place.index)?;
            let index = self.convert(index, Ty::I64, place.index.span())?;
            let (data, length) = match place.kind {
                Kind::Pointer => match self.local(place.object) {
                    Some(Local::Scalar(variable, _)) => (self.b.use_var(variable), None),
                    _ => unreachable!(),
                },
                Kind::Numbers => {
                    let (data, length) = self.list_parts(place.object);
                    (data, Some(length))
                }
                Kind::Class => {
                    let object = match self.local(place.object) {
                        Some(Local::Memory(slot, _)) => {
                            self.b.ins().stack_addr(types::I64, slot, 0)
                        }
                        Some(Local::Object(variable, _)) => self.b.use_var(variable),
                        _ => unreachable!(),
                    };
                    let body = self.load(Ty::I64, object, 0).v;
                    let items = self.load(Ty::I64, body, 0).v;
                    (items, Some(self.load(Ty::I64, body, 8).v))
                }
            };
            if let Some(length) = length {
                // The first and the last element this loop touches are in
                // the list; a negative index is not.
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
            }
            let offset = self.b.ins().imul_imm_s(index, size);
            let start = self.b.ins().iadd(data, offset);
            starts.insert(std::ptr::from_ref(*expr), start);
            if *write {
                written.push(start);
            } else {
                read.push(start);
            }
        }
        // A place that is written overlaps no other place, except itself.
        for (at, &target) in written.iter().enumerate() {
            for &other in written[..at].iter().chain(&read) {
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
        // Values that stay the same, once.
        let mut fixed: Fixed = HashMap::new();
        for step in &plan.steps {
            let (Step::Let(_, v) | Step::Store(_, v) | Step::Sum(_, v)) = step;
            self.fixed_lanes(&scan, v, lane, &mut fixed)?;
        }
        self.scopes.pop();

        let whole = self.b.ins().band_imm_s(count, !(group - 1));
        let span_bytes = self.b.ins().imul_imm_s(whole, size);
        let steps: [Value; UNROLL] =
            std::array::from_fn(|k| self.lane_numbers(lane, k as i64 * lane.count()));
        let emit = Emit {
            plan: &plan,
            scan: &scan,
            starts,
            fixed,
            first: i,
            steps,
        };
        let sums: Vec<&str> = plan
            .steps
            .iter()
            .filter_map(|s| match s {
                Step::Sum(n, _) => Some(*n),
                _ => None,
            })
            .collect();
        let zero_vector = {
            let zero = self.b.ins().iconst(types::I64, 0);
            self.b.ins().splat(types::I64X2, zero)
        };
        let carried: Vec<Value> = sums.iter().flat_map(|_| [zero_vector; UNROLL]).collect();
        let zero = self.int(0);
        let totals = self.counted(
            zero,
            span_bytes,
            16 * UNROLL as i64,
            carried,
            |this, at, carried| this.simd_turn(&emit, at, carried),
        );
        for (k, name) in sums.iter().enumerate() {
            let mut both = totals[UNROLL * k];
            for part in 1..UNROLL {
                both = self.b.ins().iadd(both, totals[UNROLL * k + part]);
            }
            let low = self.b.ins().extractlane(both, 0);
            let high = self.b.ins().extractlane(both, 1);
            let add = self.b.ins().iadd(low, high);
            if let Some(Local::Scalar(variable, _)) = self.local(name) {
                let before = self.b.use_var(variable);
                let after = self.b.ins().iadd(before, add);
                self.b.def_var(variable, after);
            }
        }
        let next = self.b.ins().iadd(i, whole);
        self.b.def_var(counter, next);
        self.b.ins().jump(plain, &[]);
        self.b.switch_to_block(plain);
        Ok(true)
    }

    /// [first, first + 1, ...] as a vector of the lane type.
    fn lane_numbers(&mut self, lane: Lane, first: i64) -> Value {
        let mut bytes = vec![];
        for k in 0..lane.count() {
            let n = first + k;
            let word: Vec<u8> = match lane {
                Lane::I64 | Lane::F64 => n.to_le_bytes().to_vec(),
                Lane::I32 | Lane::F32 => (n as i32).to_le_bytes().to_vec(),
                Lane::I16 => (n as i16).to_le_bytes().to_vec(),
                Lane::I8 => vec![n as u8],
            };
            bytes.extend(word);
        }
        let constant = self
            .b
            .func
            .dfg
            .constants
            .insert(ir::ConstantData::from(bytes));
        let ty = match lane {
            Lane::F64 => types::I64X2,
            Lane::F32 => types::I32X4,
            other => other.vector(),
        };
        self.b.ins().vconst(ty, constant)
    }

    fn fixed_lanes(
        &mut self,
        scan: &Scan<'a, '_>,
        expr: &'a HirExpr,
        lane: Lane,
        fixed: &mut Fixed,
    ) -> Res<()> {
        if scan.stays(expr) {
            let value = self.expr(expr)?;
            let value = self.convert(value, lane.ty(), expr.span())?;
            let wide = self.b.ins().splat(lane.vector(), value);
            fixed.insert(std::ptr::from_ref(expr), wide);
            return Ok(());
        }
        match expr {
            HirExpr::Binary {
                left, right, op, ..
            } => {
                self.fixed_lanes(scan, left, lane, fixed)?;
                if *op != HirBinaryOp::ShiftLeft
                    && !(*op == HirBinaryOp::Multiply && lane == Lane::I8)
                {
                    self.fixed_lanes(scan, right, lane, fixed)?;
                }
            }
            HirExpr::Call { args, .. } if scan.place(expr).is_none() => {
                for arg in args {
                    self.fixed_lanes(scan, arg, lane, fixed)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn simd_turn(&mut self, emit: &Emit<'a, '_>, at: Value, carried: &[Value]) -> Vec<Value> {
        let mut made: HashMap<&str, [Value; UNROLL]> = HashMap::new();
        let mut out = carried.to_vec();
        let mut sum = 0;
        for step in &emit.plan.steps {
            match step {
                Step::Let(name, value) => {
                    let v = self.lanes(emit, value, at, &made);
                    made.insert(name, v);
                }
                Step::Store(target, value) => {
                    let v = self.lanes(emit, value, at, &made);
                    let start = emit.starts[&std::ptr::from_ref(*target)];
                    let address = self.b.ins().iadd(start, at);
                    for (k, part) in v.iter().enumerate() {
                        self.b.ins().store(loose(), *part, address, 16 * k as i32);
                    }
                }
                Step::Sum(_, value) => {
                    let v = self.lanes(emit, value, at, &made);
                    for (k, part) in v.iter().enumerate() {
                        out[sum + k] = self.b.ins().iadd(out[sum + k], *part);
                    }
                    sum += UNROLL;
                }
            }
        }
        out
    }

    fn lanes(
        &mut self,
        emit: &Emit<'a, '_>,
        expr: &'a HirExpr,
        at: Value,
        made: &HashMap<&str, [Value; UNROLL]>,
    ) -> [Value; UNROLL] {
        let lane = emit.plan.lane;
        if let Some(&v) = emit.fixed.get(&std::ptr::from_ref(expr)) {
            return [v; UNROLL];
        }
        match expr {
            HirExpr::Identifier(name, ..) if name == emit.plan.index => {
                // first + at / size, then + [0, 1, ...] in each vector.
                let shift = i64::from(lane.bytes().trailing_zeros());
                let turns = self.b.ins().ushr_imm_u(at, shift);
                let base = self.b.ins().iadd(emit.first, turns);
                let base = match lane {
                    Lane::I64 => base,
                    Lane::I32 => self.b.ins().ireduce(types::I32, base),
                    Lane::I16 => self.b.ins().ireduce(types::I16, base),
                    _ => self.b.ins().ireduce(types::I8, base),
                };
                let wide = self.b.ins().splat(lane.vector(), base);
                emit.steps.map(|step| self.b.ins().iadd(wide, step))
            }
            HirExpr::Identifier(name, ..) => made[name.as_str()],
            HirExpr::Index { .. } => {
                let start = emit.starts[&std::ptr::from_ref(expr)];
                let address = self.b.ins().iadd(start, at);
                std::array::from_fn(|k| {
                    self.b
                        .ins()
                        .load(lane.vector(), loose(), address, 16 * k as i32)
                })
            }
            HirExpr::Binary {
                left, op, right, ..
            } => {
                let a = self.lanes(emit, left, at, made);
                if *op == HirBinaryOp::ShiftLeft {
                    let HirExpr::Integer(n, ..) = right.as_ref() else {
                        unreachable!()
                    };
                    let amount = self.b.ins().iconst(types::I32, *n);
                    return a.map(|x| self.b.ins().ishl(x, amount));
                }
                if *op == HirBinaryOp::Multiply && lane == Lane::I8 {
                    let (k, sign) = shift_form(right).unwrap();
                    let amount = self.b.ins().iconst(types::I32, i64::from(k));
                    return a.map(|x| {
                        let shifted = self.b.ins().ishl(x, amount);
                        match sign {
                            0 => shifted,
                            1 => self.b.ins().iadd(shifted, x),
                            _ => self.b.ins().isub(shifted, x),
                        }
                    });
                }
                let b = self.lanes(emit, right, at, made);
                std::array::from_fn(|k| {
                    let (x, y) = (a[k], b[k]);
                    if lane.float() {
                        match op {
                            HirBinaryOp::Add => self.b.ins().fadd(x, y),
                            HirBinaryOp::Subtract => self.b.ins().fsub(x, y),
                            HirBinaryOp::Multiply => self.b.ins().fmul(x, y),
                            _ => self.b.ins().fdiv(x, y),
                        }
                    } else {
                        match op {
                            HirBinaryOp::Add => self.b.ins().iadd(x, y),
                            HirBinaryOp::Subtract => self.b.ins().isub(x, y),
                            HirBinaryOp::Multiply => self.b.ins().imul(x, y),
                            HirBinaryOp::BitAnd => self.b.ins().band(x, y),
                            HirBinaryOp::BitOr => self.b.ins().bor(x, y),
                            _ => self.b.ins().bxor(x, y),
                        }
                    }
                })
            }
            HirExpr::Call { callee, args, .. } => {
                let x = self.lanes(emit, &args[0], at, made);
                let root = callee_name(callee) == "sqrt";
                x.map(|x| match root {
                    true => self.b.ins().sqrt(x),
                    false => self.b.ins().fabs(x),
                })
            }
            _ => unreachable!("not in the plan: {expr:?} {:?}", emit.scan.lane),
        }
    }
}

/// The expressions of the places that `Scan::places` finds, in its order.
fn collect_reads<'a>(scan: &Scan<'a, '_>, expr: &'a HirExpr, out: &mut Vec<&'a HirExpr>) {
    if scan.place(expr).is_some() {
        out.push(expr);
        return;
    }
    match expr {
        HirExpr::Binary { left, right, .. } => {
            collect_reads(scan, left, out);
            collect_reads(scan, right, out);
        }
        HirExpr::Call { args, .. } => args.iter().for_each(|a| collect_reads(scan, a, out)),
        _ => {}
    }
}

// ---- Searches: `while test(p[n]): n += 1` ----
//
// The loop stops at the first byte that fails the test, a terminator the
// program relies on (the 0 after text, a quote in JSON), so its length is
// not known. Sixteen bytes are read at once whenever they lie in one page of
// memory (4096 bytes, the unit the system maps): if the byte where the loop
// stops is readable, so is the rest of its page. Within 15 bytes of a page's
// end, bytes go one by one. The test is only comparisons, so testing bytes
// after the stop changes nothing, and the counter ends where the plain loop
// ends it (the plain loop then runs no turn). Short texts need one step.

/// How the loop reads its byte: `p[n]` (a pointer plus the counter) or
/// `hw_read8(at)` (the counter is the address), in the runtime.
struct Search<'a> {
    counter: &'a str,
    base: Option<&'a str>,
    test: &'a HirExpr,
}

fn is_byte(expr: &HirExpr, search: &Search) -> bool {
    match (expr, search.base) {
        (HirExpr::Index { object, index, .. }, Some(base)) => {
            matches!(object.as_ref(), HirExpr::Identifier(p, Type::Pointer(inner), _)
                if p == base && **inner == Type::U8)
                && matches!(index.as_ref(), HirExpr::Identifier(n, ..) if n == search.counter)
        }
        (HirExpr::Call { callee, args, .. }, None) => {
            callee_name(callee) == "hw_read8"
                && matches!(args.as_slice(), [HirExpr::Identifier(n, ..)] if n == search.counter)
        }
        _ => false,
    }
}

/// Comparisons of the byte with numbers 0 to 255, joined by and / or.
fn is_test(expr: &HirExpr, search: &Search) -> bool {
    match expr {
        HirExpr::Binary {
            left, op, right, ..
        } => match op {
            HirBinaryOp::And | HirBinaryOp::Or => is_test(left, search) && is_test(right, search),
            HirBinaryOp::Equal
            | HirBinaryOp::NotEqual
            | HirBinaryOp::Less
            | HirBinaryOp::LessEqual
            | HirBinaryOp::Greater
            | HirBinaryOp::GreaterEqual => {
                is_byte(left, search)
                    && matches!(right.as_ref(), HirExpr::Integer(n, ..) if (0..=255).contains(n))
            }
            _ => false,
        },
        _ => false,
    }
}

fn search<'a>(condition: &'a HirExpr, body: &'a [HirStmt]) -> Option<Search<'a>> {
    let [HirStmt::Assign {
        target: HirExpr::Identifier(counter, Type::I64, _),
        value:
            HirExpr::Binary {
                left,
                op: HirBinaryOp::Add,
                right,
                ..
            },
        ..
    }] = body
    else {
        return None;
    };
    if !matches!(left.as_ref(), HirExpr::Identifier(n, ..) if n == counter)
        || !matches!(right.as_ref(), HirExpr::Integer(1, ..))
    {
        return None;
    }
    // The byte that the test reads tells which form it is.
    let mut base = None;
    let mut pointer = false;
    walk_expr(condition, &mut |e| {
        if let HirExpr::Index { object, .. } = e {
            if let HirExpr::Identifier(p, ..) = object.as_ref() {
                base = Some(p.as_str());
                pointer = true;
            }
        }
    });
    let found = Search {
        counter,
        base: if pointer { base } else { None },
        test: condition,
    };
    (base.is_none_or(|b| b != counter.as_str()) && is_test(condition, &found)).then_some(found)
}

impl<'a> Lowering<'_, '_, 'a> {
    /// Moves the counter of a search loop to where the loop stops, 16 bytes
    /// at a time; the loop itself follows and runs no turn.
    pub(super) fn search_loop(&mut self, condition: &'a HirExpr, body: &'a [HirStmt]) -> Res<()> {
        if std::env::var_os("AGILANG_NO_SIMD").is_some() || self.module.target.os.is_bare() {
            return Ok(());
        }
        let Some(found) = search(condition, body) else {
            return Ok(());
        };
        let Some(Local::Scalar(counter, Ty::I64)) = self.local(found.counter) else {
            return Ok(());
        };
        let base = match found.base {
            Some(p) => match self.local(p) {
                Some(Local::Scalar(variable, Ty::Pointer)) => self.b.use_var(variable),
                _ => return Ok(()),
            },
            None => self.int(0),
        };
        if std::env::var_os("AGILANG_SIMD_REPORT").is_some() {
            eprintln!("simd: {} search, 16 bytes", self.name);
        }
        let start = self.b.use_var(counter);
        let head = self.b.create_block();
        let wide = self.b.create_block();
        let one = self.b.create_block();
        let stop = self.b.create_block();
        let done = self.b.create_block();
        for block in [head, wide, one, stop, done] {
            self.b.append_block_param(block, types::I64);
        }
        self.b.ins().jump(head, &[start.into()]);

        // Sixteen bytes from here stay in this page of memory (4096 bytes)?
        self.b.switch_to_block(head);
        let n = self.b.block_params(head)[0];
        let address = self.b.ins().iadd(base, n);
        let in_page = self.b.ins().band_imm_s(address, 4095);
        let fits = self
            .b
            .ins()
            .icmp_imm_s(IntCC::UnsignedLessThanOrEqual, in_page, 4096 - 16);
        self.b.ins().brif(fits, wide, &[n.into()], one, &[n.into()]);

        // Sixteen at once.
        self.b.switch_to_block(wide);
        let n = self.b.block_params(wide)[0];
        let address = self.b.ins().iadd(base, n);
        let bytes = self.b.ins().load(types::I8X16, loose(), address, 0);
        let go = self.byte_test(found.test, bytes, true);
        let bits = self.b.ins().vhigh_bits(types::I32, go);
        let all = self.b.ins().icmp_imm_s(IntCC::Equal, bits, 0xFFFF);
        let after = self.b.ins().iadd_imm_s(n, 16);
        self.b
            .ins()
            .brif(all, head, &[after.into()], stop, &[n.into()]);
        self.b.switch_to_block(stop);
        let n = self.b.block_params(stop)[0];
        let fails = self.b.ins().bnot(bits);
        let first = self.b.ins().ctz(fails);
        let first = self.b.ins().uextend(types::I64, first);
        let at = self.b.ins().iadd(n, first);
        self.b.ins().jump(done, &[at.into()]);

        // Near the end of a page: one byte.
        self.b.switch_to_block(one);
        let n = self.b.block_params(one)[0];
        let address = self.b.ins().iadd(base, n);
        let byte = self.b.ins().load(types::I8, loose(), address, 0);
        let go = self.byte_test(found.test, byte, false);
        let next = self.b.ins().iadd_imm_s(n, 1);
        self.b
            .ins()
            .brif(go, head, &[next.into()], done, &[n.into()]);

        self.b.switch_to_block(done);
        let n = self.b.block_params(done)[0];
        self.b.def_var(counter, n);
        for block in [head, wide, one, stop] {
            self.b.seal_block(block);
        }
        Ok(())
    }

    /// The test for one byte (an i8, true as non-zero) or for sixteen (a
    /// mask: all ones where it holds).
    fn byte_test(&mut self, test: &HirExpr, byte: Value, wide: bool) -> Value {
        let HirExpr::Binary {
            left, op, right, ..
        } = test
        else {
            unreachable!()
        };
        match op {
            HirBinaryOp::And | HirBinaryOp::Or => {
                let a = self.byte_test(left, byte, wide);
                let b = self.byte_test(right, byte, wide);
                match op {
                    HirBinaryOp::And => self.b.ins().band(a, b),
                    _ => self.b.ins().bor(a, b),
                }
            }
            _ => {
                let HirExpr::Integer(n, ..) = right.as_ref() else {
                    unreachable!()
                };
                let cc = match op {
                    HirBinaryOp::Equal => IntCC::Equal,
                    HirBinaryOp::NotEqual => IntCC::NotEqual,
                    HirBinaryOp::Less => IntCC::UnsignedLessThan,
                    HirBinaryOp::LessEqual => IntCC::UnsignedLessThanOrEqual,
                    HirBinaryOp::Greater => IntCC::UnsignedGreaterThan,
                    _ => IntCC::UnsignedGreaterThanOrEqual,
                };
                let value = self.b.ins().iconst(types::I8, *n as u8 as i64);
                if wide {
                    let value = self.b.ins().splat(types::I8X16, value);
                    self.b.ins().icmp(cc, byte, value)
                } else {
                    self.b.ins().icmp(cc, byte, value)
                }
            }
        }
    }
}
