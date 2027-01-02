//! Loops that only move elements from one place to another become one call
//! of `rt_mem_copy`, which moves eight bytes (or more) at a time.
//!
//! while i < end:            while k > low:
//!     a[i + p] = b[i + q]       a[k + p] = b[k + q]
//!     i += 1                    k -= 1
//!
//! The call is made only when it gives exactly what the loop gives: the
//! ranges do not overlap, or they overlap in the direction that the loop
//! moves anyway. Otherwise the loop runs as it is written. Afterwards the
//! counter holds the value the loop would have left, so the loop that follows
//! ends at once.

use super::*;

struct Copy<'a> {
    counter: &'a str,
    /// `i < end`, `k > low` or `k >= low`.
    bound: &'a HirExpr,
    up: bool,
    inclusive: bool,
    target: &'a str,
    target_offset: Offset<'a>,
    source: &'a str,
    source_offset: Offset<'a>,
    element: &'a Type,
}

/// What is added to the counter: nothing, or plus or minus a whole number
/// or a whole-number variable other than the counter.
#[derive(Clone, Copy)]
enum Offset<'a> {
    None,
    Add(&'a HirExpr),
    Subtract(&'a HirExpr),
}

fn offset<'a>(expr: &'a HirExpr, counter: &str) -> Option<Offset<'a>> {
    match expr {
        HirExpr::Identifier(name, ..) if name == counter => Some(Offset::None),
        HirExpr::Binary {
            left, op, right, ..
        } => {
            let HirExpr::Identifier(name, ..) = left.as_ref() else {
                return None;
            };
            let fixed = match right.as_ref() {
                HirExpr::Integer(n, ..) => n.unsigned_abs() <= 1 << 20,
                HirExpr::Identifier(other, Type::I64, _) => other != counter,
                _ => false,
            };
            if name != counter || !fixed {
                return None;
            }
            match op {
                HirBinaryOp::Add => Some(Offset::Add(right)),
                HirBinaryOp::Subtract => Some(Offset::Subtract(right)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// `pointer[index]` of a pointer variable to numbers.
fn element<'a>(expr: &'a HirExpr, counter: &str) -> Option<(&'a str, Offset<'a>, &'a Type)> {
    let HirExpr::Index { object, index, .. } = expr else {
        return None;
    };
    let HirExpr::Identifier(name, Type::Pointer(inner), _) = object.as_ref() else {
        return None;
    };
    let numbers = matches!(
        inner.as_ref(),
        Type::I8
            | Type::I16
            | Type::I32
            | Type::I64
            | Type::U8
            | Type::U16
            | Type::U32
            | Type::U64
            | Type::UIntPtr
            | Type::PhysAddr
            | Type::VirtAddr
            | Type::Handle(_)
            | Type::F32
            | Type::F64
    );
    (numbers && name != counter).then_some((name.as_str(), offset(index, counter)?, inner))
}

/// `counter = counter + 1` (up) or `counter = counter - 1`.
fn step(stmt: &HirStmt, counter: &str, up: bool) -> bool {
    let want = if up {
        HirBinaryOp::Add
    } else {
        HirBinaryOp::Subtract
    };
    matches!(stmt, HirStmt::Assign {
        target: HirExpr::Identifier(name, ..),
        value: HirExpr::Binary { left, op, right, .. },
        ..
    } if name == counter
        && *op == want
        && matches!(left.as_ref(), HirExpr::Identifier(name, ..) if name == counter)
        && matches!(right.as_ref(), HirExpr::Integer(1, ..)))
}

fn plan<'a>(condition: &'a HirExpr, body: &'a [HirStmt]) -> Option<Copy<'a>> {
    let HirExpr::Binary {
        left,
        op,
        right: bound,
        ..
    } = condition
    else {
        return None;
    };
    let (up, inclusive) = match op {
        HirBinaryOp::Less => (true, false),
        HirBinaryOp::Greater => (false, false),
        HirBinaryOp::GreaterEqual => (false, true),
        _ => return None,
    };
    let HirExpr::Identifier(counter, Type::I64, _) = left.as_ref() else {
        return None;
    };
    let fixed = match bound.as_ref() {
        HirExpr::Integer(..) => true,
        HirExpr::Identifier(name, Type::I64, _) => name != counter,
        _ => false,
    };
    let [HirStmt::Assign { target, value, .. }, last] = body else {
        return None;
    };
    if !fixed || !step(last, counter, up) {
        return None;
    }
    let (target, target_offset, kind) = element(target, counter)?;
    let (source, source_offset, from) = element(value, counter)?;
    let same_bound =
        matches!(bound.as_ref(), HirExpr::Identifier(name, ..) if name == target || name == source);
    (from == kind && !same_bound).then_some(Copy {
        counter,
        bound,
        up,
        inclusive,
        target,
        target_offset,
        source,
        source_offset,
        element: kind,
    })
}

impl<'a> Lowering<'_, '_, 'a> {
    pub(super) fn copy_loop(&mut self, condition: &'a HirExpr, body: &'a [HirStmt]) -> Res<()> {
        // The copy routines of the runtime do not call themselves.
        if self.unit == Unit::Runtime && matches!(self.name, "rt_mem_copy" | "copy_bytes") {
            return Ok(());
        }
        let Some(plan) = plan(condition, body) else {
            return Ok(());
        };
        let pointer = |this: &Self, name: &str| match this.local(name) {
            Some(Local::Scalar(variable, Ty::Pointer)) => Some(variable),
            _ => None,
        };
        let (Some(Local::Scalar(counter, Ty::I64)), Some(target), Some(source)) = (
            self.local(plan.counter),
            pointer(self, plan.target),
            pointer(self, plan.source),
        ) else {
            return Ok(());
        };
        // Bounds and offsets are variables that cannot change behind the
        // loop's back.
        let mut fixed = vec![plan.bound];
        for offset in [plan.target_offset, plan.source_offset] {
            if let Offset::Add(e) | Offset::Subtract(e) = offset {
                fixed.push(e);
            }
        }
        for e in fixed {
            if let HirExpr::Identifier(name, ..) = e {
                if name == plan.target
                    || name == plan.source
                    || !matches!(self.local(name), Some(Local::Scalar(_, Ty::I64)))
                {
                    return Ok(());
                }
            }
        }
        let inner = self.module.ty(plan.element, Span::default())?;
        let size = i64::from(self.module.layout(inner).0);

        let plain = self.b.create_block();
        let start = self.b.use_var(counter);
        let bound = self.expr(plan.bound)?.v;
        // The rounds, the first index of the lowest round and where the
        // counter ends.
        let (count, lowest, end) = if plan.up {
            (self.b.ins().isub(bound, start), start, bound)
        } else if plan.inclusive {
            let rounds = self.b.ins().isub(start, bound);
            let rounds = self.b.ins().iadd_imm_s(rounds, 1);
            (rounds, bound, self.b.ins().iadd_imm_s(bound, -1))
        } else {
            let rounds = self.b.ins().isub(start, bound);
            (rounds, self.b.ins().iadd_imm_s(bound, 1), bound)
        };
        let some = if plan.up {
            self.b.ins().icmp(IntCC::SignedLessThan, start, bound)
        } else if plan.inclusive {
            self.b
                .ins()
                .icmp(IntCC::SignedGreaterThanOrEqual, start, bound)
        } else {
            self.b.ins().icmp(IntCC::SignedGreaterThan, start, bound)
        };
        self.go_on(some, plain);
        // Short moves and absurd ones stay loops.
        let worth = self.b.ins().icmp_imm_s(IntCC::SignedGreaterThan, count, 4);
        self.go_on(worth, plain);
        let sane = self
            .b
            .ins()
            .icmp_imm_s(IntCC::SignedLessThan, count, 1 << 40);
        self.go_on(sane, plain);
        let low = self
            .b
            .ins()
            .icmp_imm_s(IntCC::SignedGreaterThan, lowest, -(1 << 40));
        self.go_on(low, plain);
        let high = self
            .b
            .ins()
            .icmp_imm_s(IntCC::SignedLessThan, lowest, 1 << 40);
        self.go_on(high, plain);

        let bytes = self.b.ins().imul_imm_s(count, size);
        let at = |this: &mut Self, base: Variable, extra: Offset<'a>| -> Res<Value> {
            let index = match extra {
                Offset::None => lowest,
                Offset::Add(e) | Offset::Subtract(e) => {
                    let n = this.expr(e)?.v;
                    let far = this.b.ins().iabs(n);
                    let near = this
                        .b
                        .ins()
                        .icmp_imm_s(IntCC::UnsignedLessThan, far, 1 << 40);
                    this.go_on(near, plain);
                    if matches!(extra, Offset::Add(_)) {
                        this.b.ins().iadd(lowest, n)
                    } else {
                        this.b.ins().isub(lowest, n)
                    }
                }
            };
            let offset = this.b.ins().imul_imm_s(index, size);
            let base = this.b.use_var(base);
            Ok(this.b.ins().iadd(base, offset))
        };
        let to = at(self, target, plan.target_offset)?;
        let from = at(self, source, plan.source_offset)?;
        // Going up, the loop moves like memmove when the target starts at or
        // before the source or past its end; going down, at or after the
        // source or before it.
        let (before, after) = if plan.up {
            let before = self.b.ins().icmp(IntCC::UnsignedLessThanOrEqual, to, from);
            let past = self.b.ins().iadd(from, bytes);
            let after = self
                .b
                .ins()
                .icmp(IntCC::UnsignedGreaterThanOrEqual, to, past);
            (before, after)
        } else {
            let after = self
                .b
                .ins()
                .icmp(IntCC::UnsignedGreaterThanOrEqual, to, from);
            let past = self.b.ins().iadd(to, bytes);
            let before = self
                .b
                .ins()
                .icmp(IntCC::UnsignedLessThanOrEqual, past, from);
            (before, after)
        };
        let good = self.b.ins().bor(before, after);
        self.go_on(good, plain);
        self.runtime(
            "rt_mem_copy",
            &[
                Val {
                    v: to,
                    ty: Ty::Pointer,
                },
                Val {
                    v: from,
                    ty: Ty::Pointer,
                },
                Val {
                    v: bytes,
                    ty: Ty::I64,
                },
            ],
        );
        self.b.def_var(counter, end);
        self.b.ins().jump(plain, &[]);
        self.b.switch_to_block(plain);
        Ok(())
    }
}
