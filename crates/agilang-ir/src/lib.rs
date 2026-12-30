use agilang_source::Span;
use agilang_symbols::Symbol;
use agilang_types::Type;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HirProgram {
    pub structs: Vec<HirStruct>,
    pub enums: Vec<HirEnum>,
    pub aliases: Vec<HirTypeAlias>,
    #[serde(default)]
    pub globals: Vec<HirGlobal>,
    pub functions: Vec<HirFunction>,
}

/// A variable that every function shares. It starts with a constant.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HirGlobal {
    pub name: String,
    pub ty: Type,
    pub value: HirExpr,
    pub span: Span,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HirStruct {
    pub name: String,
    pub fields: Vec<HirStructField>,
    pub span: Span,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HirStructField {
    pub name: String,
    pub ty: Type,
    pub span: Span,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HirEnum {
    pub name: String,
    pub variants: Vec<HirEnumVariant>,
    pub span: Span,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HirEnumVariant {
    pub name: String,
    pub span: Span,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HirMatchArm {
    pub pattern: HirMatchPattern,
    pub body: Vec<HirStmt>,
    pub span: Span,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum HirMatchPattern {
    EnumVariant {
        enum_name: String,
        variant: String,
        span: Span,
    },
    Wildcard {
        span: Span,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HirTypeAlias {
    pub name: String,
    pub target: Type,
    pub span: Span,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HirFunction {
    pub name: String,
    pub params: Vec<HirParameter>,
    pub return_type: Type,
    pub body: Vec<HirStmt>,
    pub local_symbols: Vec<Symbol>,
    pub span: Span,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HirParameter {
    pub name: String,
    pub ty: Type,
    pub span: Span,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum HirStmt {
    Let {
        name: String,
        ty: Type,
        value: HirExpr,
        mutable: bool,
        span: Span,
    },
    Assign {
        target: HirExpr,
        value: HirExpr,
        span: Span,
    },
    Return {
        value: Option<HirExpr>,
        span: Span,
    },
    Break {
        span: Span,
    },
    Continue {
        span: Span,
    },
    If {
        condition: HirExpr,
        then_body: Vec<HirStmt>,
        else_body: Vec<HirStmt>,
        span: Span,
    },
    Match {
        subject: HirExpr,
        arms: Vec<HirMatchArm>,
        exhaustive: bool,
        span: Span,
    },
    While {
        condition: HirExpr,
        body: Vec<HirStmt>,
        span: Span,
    },
    ForIn {
        key_name: String,
        value_name: Option<String>,
        iterable: HirExpr,
        body: Vec<HirStmt>,
        span: Span,
    },
    Expr(HirExpr),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HirBinaryOp {
    Add,
    Subtract,
    Multiply,
    Divide,
    Equal,
    NotEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    And,
    Or,
    Remainder,
    BitAnd,
    BitOr,
    BitXor,
    ShiftLeft,
    ShiftRight,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum HirExpr {
    Identifier(String, Type, Span),
    Integer(i64, Type, Span),
    Float(f64, Type, Span),
    String(String, Type, Span),
    Bool(bool, Type, Span),
    ListLiteral(Vec<HirExpr>, Type, Span),
    ObjectLiteral(Vec<(String, HirExpr)>, Type, Span),
    EnumVariant {
        enum_name: String,
        variant: String,
        ty: Type,
        span: Span,
    },
    MemberAccess {
        object: Box<HirExpr>,
        member: String,
        ty: Type,
        span: Span,
    },
    Index {
        object: Box<HirExpr>,
        index: Box<HirExpr>,
        ty: Type,
        span: Span,
    },
    Call {
        callee: Box<HirExpr>,
        args: Vec<HirExpr>,
        ty: Type,
        span: Span,
    },
    Binary {
        left: Box<HirExpr>,
        op: HirBinaryOp,
        right: Box<HirExpr>,
        ty: Type,
        span: Span,
    },
}

impl HirExpr {
    pub fn ty(&self) -> &Type {
        match self {
            Self::Identifier(_, ty, _) => ty,
            Self::Integer(_, ty, _) => ty,
            Self::Float(_, ty, _) => ty,
            Self::String(_, ty, _) => ty,
            Self::Bool(_, ty, _) => ty,
            Self::ListLiteral(_, ty, _) => ty,
            Self::ObjectLiteral(_, ty, _) => ty,
            Self::EnumVariant { ty, .. } => ty,
            Self::MemberAccess { ty, .. } => ty,
            Self::Index { ty, .. } => ty,
            Self::Call { ty, .. } => ty,
            Self::Binary { ty, .. } => ty,
        }
    }

    pub fn span(&self) -> Span {
        match self {
            Self::Identifier(_, _, span) => *span,
            Self::Integer(_, _, span) => *span,
            Self::Float(_, _, span) => *span,
            Self::String(_, _, span) => *span,
            Self::Bool(_, _, span) => *span,
            Self::ListLiteral(_, _, span) => *span,
            Self::ObjectLiteral(_, _, span) => *span,
            Self::EnumVariant { span, .. } => *span,
            Self::MemberAccess { span, .. } => *span,
            Self::Index { span, .. } => *span,
            Self::Call { span, .. } => *span,
            Self::Binary { span, .. } => *span,
        }
    }
}

impl HirFunction {
    /// Methods work on the object itself: their first parameter, `self`, is a
    /// reference and not a copy.
    pub fn is_method(&self) -> bool {
        is_method_name(&self.name) && self.params.first().is_some_and(|p| p.name == "self")
    }
}

/// Methods are named `Class__method`; `Class__new` creates objects.
pub fn is_method_name(name: &str) -> bool {
    name.split_once("__")
        .is_some_and(|(class, method)| !class.is_empty() && method != "new")
}

impl HirProgram {
    /// Whether values of the type point at text or list memory.
    pub fn holds_memory(&self, ty: &Type) -> bool {
        match ty {
            Type::Struct(name) => self
                .structs
                .iter()
                .find(|s| s.name == *name)
                .map_or(true, |s| s.fields.iter().any(|f| self.holds_memory(&f.ty))),
            Type::Enum(_) | Type::Bool | Type::Pointer(_) | Type::Function(_) => false,
            other => !other.is_numeric(),
        }
    }

    /// Whether a function may release the text and lists it created when it
    /// returns. A method that can store them in its object must not.
    pub fn may_release(&self, function: &HirFunction) -> bool {
        !function.is_method()
            || !self.holds_memory(&function.params[0].ty)
            || !self.changes_object(function, &mut vec![])
    }

    fn changes_object<'a>(&'a self, method: &'a HirFunction, seen: &mut Vec<&'a str>) -> bool {
        if seen.contains(&method.name.as_str()) {
            return false;
        }
        seen.push(&method.name);
        self.changes_in(&method.body, seen)
    }

    fn changes_in<'a>(&'a self, body: &'a [HirStmt], seen: &mut Vec<&'a str>) -> bool {
        body.iter().any(|stmt| match stmt {
            HirStmt::Assign { target, value, .. } => {
                is_part_of_self(target) || self.changes_by(value, seen)
            }
            HirStmt::Let { value, .. } | HirStmt::Expr(value) => self.changes_by(value, seen),
            HirStmt::Return { value, .. } => {
                value.as_ref().is_some_and(|v| self.changes_by(v, seen))
            }
            HirStmt::If {
                condition,
                then_body,
                else_body,
                ..
            } => {
                self.changes_by(condition, seen)
                    || self.changes_in(then_body, seen)
                    || self.changes_in(else_body, seen)
            }
            HirStmt::Match { subject, arms, .. } => {
                self.changes_by(subject, seen)
                    || arms.iter().any(|arm| self.changes_in(&arm.body, seen))
            }
            HirStmt::While {
                condition, body, ..
            } => self.changes_by(condition, seen) || self.changes_in(body, seen),
            HirStmt::ForIn { iterable, body, .. } => {
                self.changes_by(iterable, seen) || self.changes_in(body, seen)
            }
            HirStmt::Break { .. } | HirStmt::Continue { .. } => false,
        })
    }

    fn changes_by<'a>(&'a self, expr: &'a HirExpr, seen: &mut Vec<&'a str>) -> bool {
        match expr {
            HirExpr::Call { callee, args, .. } => {
                if let (HirExpr::Identifier(name, _, _), Some(first)) =
                    (callee.as_ref(), args.first())
                {
                    if is_method_name(name) && is_part_of_self(first) {
                        let method = self.functions.iter().find(|f| f.name == *name);
                        if method.is_some_and(|m| self.changes_object(m, seen)) {
                            return true;
                        }
                    }
                }
                args.iter().any(|arg| self.changes_by(arg, seen))
            }
            HirExpr::ListLiteral(items, _, _) => items.iter().any(|e| self.changes_by(e, seen)),
            HirExpr::ObjectLiteral(items, _, _) => {
                items.iter().any(|(_, e)| self.changes_by(e, seen))
            }
            HirExpr::MemberAccess { object, .. } => self.changes_by(object, seen),
            HirExpr::Index { object, index, .. } => {
                self.changes_by(object, seen) || self.changes_by(index, seen)
            }
            HirExpr::Binary { left, right, .. } => {
                self.changes_by(left, seen) || self.changes_by(right, seen)
            }
            _ => false,
        }
    }
}

fn is_part_of_self(expr: &HirExpr) -> bool {
    match expr {
        HirExpr::Identifier(name, _, _) => name == "self",
        HirExpr::MemberAccess { object, .. } | HirExpr::Index { object, .. } => {
            is_part_of_self(object)
        }
        _ => false,
    }
}
