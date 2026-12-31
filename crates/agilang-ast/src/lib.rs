//! Abstract syntax tree for the bootstrap AGILANG language subset.
use agilang_source::Span;

pub mod visit;

#[derive(Debug, Clone, PartialEq)]
pub struct Program {
    pub module_name: Option<ModuleDecl>,
    pub imports: Vec<ImportDecl>,
    pub structs: Vec<StructDecl>,
    pub enums: Vec<EnumDecl>,
    pub aliases: Vec<TypeAliasDecl>,
    /// `let` and `const` outside functions.
    pub globals: Vec<Stmt>,
    pub externs: Vec<ExternDecl>,
    pub functions: Vec<Function>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModuleDecl {
    pub path: String,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImportDecl {
    pub path: String,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StructDecl {
    pub name: String,
    /// `T` in `class Box<T>`. Each use such as `Box<i64>` is a type of its own.
    pub type_params: Vec<String>,
    pub fields: Vec<StructField>,
    pub kind: StructKind,
    pub span: Span,
}

/// What a struct was in the program. Enums that hold values and interfaces
/// become structs.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum StructKind {
    #[default]
    Plain,
    /// Its fields share their memory.
    Union,
    /// The field `agi_tag` says which variant it is; the values of variant
    /// `V` are the fields `V_0`, `V_1`...
    Variants(Vec<DataVariant>),
    /// Its fields hold the methods of an object.
    Interface,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DataVariant {
    pub name: String,
    /// For each value whether it lives behind a pointer.
    pub boxed: Vec<bool>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StructField {
    pub name: String,
    pub ty: TypeRef,
    /// `16` in `name: u8[16]`, else 0.
    pub count: i64,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EnumDecl {
    pub name: String,
    pub variants: Vec<EnumVariant>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EnumVariant {
    pub name: String,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypeAliasDecl {
    pub name: String,
    pub target: TypeRef,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MatchArm {
    pub pattern: MatchPattern,
    /// `if` after the pattern.
    pub guard: Option<Expr>,
    pub body: Vec<Stmt>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum MatchPattern {
    EnumVariant {
        enum_name: String,
        variant: String,
        span: Span,
    },
    Wildcard {
        span: Span,
    },
    /// `Shape.Circle(r)`, with a name for each value.
    Data {
        enum_name: String,
        variant: String,
        names: Vec<String>,
        span: Span,
    },
    /// A number, text or another constant.
    Value(Expr),
    /// `1 | 2 | 3`
    Any(Vec<MatchPattern>),
}
impl MatchPattern {
    pub fn span(&self) -> Span {
        match self {
            Self::EnumVariant { span, .. } | Self::Wildcard { span } | Self::Data { span, .. } => {
                *span
            }
            Self::Value(value) => value.span(),
            Self::Any(patterns) => patterns[0].span(),
        }
    }
}
#[derive(Debug, Clone, PartialEq)]
pub struct Function {
    pub name: String,
    pub type_params: Vec<String>,
    pub params: Vec<Parameter>,
    pub return_type: Option<TypeRef>,
    pub body: Vec<Stmt>,
    pub span: Span,
}
#[derive(Debug, Clone, PartialEq)]
pub struct Parameter {
    pub name: String,
    pub ty: Option<TypeRef>,
    /// Used when a call leaves the argument out.
    pub default: Option<Expr>,
    /// `...names: string` takes all further arguments as a list.
    pub rest: bool,
    pub span: Span,
}
impl Parameter {
    pub fn new(name: impl Into<String>, ty: Option<TypeRef>, span: Span) -> Self {
        Self {
            name: name.into(),
            ty,
            default: None,
            rest: false,
            span,
        }
    }
}
/// `extern "m" fn cbrt(x: f64) -> f64`: a function of a C library.
#[derive(Debug, Clone, PartialEq)]
pub struct ExternDecl {
    pub function: Function,
    pub library: String,
}
#[derive(Debug, Clone, PartialEq)]
pub struct TypeRef {
    pub name: String,
    pub span: Span,
}
#[derive(Debug, Clone, PartialEq)]
pub enum Stmt {
    Let {
        name: String,
        ty: Option<TypeRef>,
        value: Expr,
        mutable: bool,
        span: Span,
    },
    Assign {
        target: Expr,
        value: Expr,
        span: Span,
    },
    Return {
        value: Option<Expr>,
        span: Span,
    },
    Break {
        span: Span,
    },
    Continue {
        span: Span,
    },
    If {
        condition: Expr,
        then_body: Vec<Stmt>,
        else_body: Vec<Stmt>,
        span: Span,
    },
    Match {
        subject: Expr,
        arms: Vec<MatchArm>,
        span: Span,
    },
    While {
        condition: Expr,
        body: Vec<Stmt>,
        span: Span,
    },
    ForIn {
        key_name: String,
        value_name: Option<String>,
        iterable: Expr,
        body: Vec<Stmt>,
        span: Span,
    },
    Expr(Expr),
    /// `try:` with `catch e:`, `finally:` or both.
    Try {
        body: Vec<Stmt>,
        catch: Option<(Option<String>, Vec<Stmt>)>,
        finally: Vec<Stmt>,
        span: Span,
    },
}
#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    /// `fn(x: i64) => x * 2`, or a function inside a function.
    Lambda(Box<Function>),
    /// `name = value` between the arguments of a call. `...values` has the
    /// name `...`.
    Named(String, Box<Expr>, Span),
    Identifier(String, Span),
    Integer(i64, Span),
    Float(f64, Span),
    String(String, Span),
    Bool(bool, Span),
    ListLiteral(Vec<Expr>, Span),
    ObjectLiteral(Vec<(String, Expr)>, Span),
    MemberAccess {
        object: Box<Expr>,
        member: String,
        span: Span,
    },
    Index {
        object: Box<Expr>,
        index: Box<Expr>,
        span: Span,
    },
    Call {
        callee: Box<Expr>,
        args: Vec<Expr>,
        span: Span,
    },
    Binary {
        left: Box<Expr>,
        op: BinaryOp,
        right: Box<Expr>,
        span: Span,
    },
    Unary {
        op: UnaryOp,
        operand: Box<Expr>,
        span: Span,
    },
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    /// The address of a variable, field or element: `&x`
    AddressOf,
    /// Arithmetic negation: `-x`
    Negate,
    /// Logical negation: `not x`
    Not,
    /// Bitwise complement: `~x`
    BitNot,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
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
impl Expr {
    pub fn span(&self) -> Span {
        match self {
            Self::Lambda(function) => function.span,
            Self::Identifier(_, s)
            | Self::Named(_, _, s)
            | Self::Integer(_, s)
            | Self::Float(_, s)
            | Self::String(_, s)
            | Self::Bool(_, s)
            | Self::ListLiteral(_, s)
            | Self::ObjectLiteral(_, s) => *s,
            Self::MemberAccess { span, .. }
            | Self::Index { span, .. }
            | Self::Call { span, .. }
            | Self::Binary { span, .. }
            | Self::Unary { span, .. } => *span,
        }
    }
}
