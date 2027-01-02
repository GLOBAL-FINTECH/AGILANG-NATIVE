mod escape;
pub mod native_elf;

use agilang_source::Span;
use agilang_symbols::Symbol;
use agilang_types::{FunctionType, Type};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HirProgram {
    pub structs: Vec<HirStruct>,
    pub enums: Vec<HirEnum>,
    pub aliases: Vec<HirTypeAlias>,
    #[serde(default)]
    pub globals: Vec<HirGlobal>,
    /// Functions of C libraries.
    #[serde(default)]
    pub externs: Vec<HirExtern>,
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
pub struct HirExtern {
    pub name: String,
    pub params: Vec<Type>,
    pub return_type: Type,
    pub library: String,
    pub span: Span,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HirStruct {
    pub name: String,
    pub fields: Vec<HirStructField>,
    /// All fields share their memory.
    #[serde(default)]
    pub union: bool,
    pub span: Span,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HirStructField {
    pub name: String,
    pub ty: Type,
    /// Number of elements of an array, else 0. The field itself then stands
    /// for the address of the first one.
    #[serde(default)]
    pub count: i64,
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
    /// Whether values of the type lead to memory that calls hand out: text,
    /// lists, or anything behind a pointer.
    pub fn holds_memory(&self, ty: &Type) -> bool {
        match ty {
            Type::Struct(name) => self
                .structs
                .iter()
                .find(|s| s.name == *name)
                .map_or(true, |s| s.fields.iter().any(|f| self.holds_memory(&f.ty))),
            Type::Enum(_) | Type::Bool | Type::Void => false,
            other => !other.is_numeric(),
        }
    }

    /// Functions that keep the text, lists and objects they created when they
    /// return, for one of their callers to release: those that may have put
    /// them where code outside can find them, and those that start tasks.
    pub fn keeping(&self) -> HashSet<String> {
        escape::keeping(self)
    }

    /// `try` bodies that only give new values to the variables around them.
    pub fn quiet_try(&self) -> HashSet<String> {
        escape::quiet_try(self)
    }

    /// Region functions whose region memory may outlive region_free, with
    /// where (escape.rs, "Region safety").
    pub fn region_errors(&self) -> Vec<(String, Span)> {
        escape::region_errors(self)
    }

    /// Functions that never put memory where it outlives the call.
    pub fn quiet(&self) -> HashSet<String> {
        escape::quiet(self)
    }

    /// Whether calling a value of this type may keep memory of the caller.
    pub fn values_keep(&self, ty: &FunctionType) -> bool {
        escape::values_keep(self, ty)
    }
}
