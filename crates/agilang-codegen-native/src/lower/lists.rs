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
