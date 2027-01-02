use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Type {
    I8,
    I16,
    U8,
    U16,
    I32,
    I64,
    U32,
    U64,
    /// `uintptr`: an address as a whole number (64 bits, unsigned). It is a
    /// number in every operation, but kept apart from `i64` and `u64` so the
    /// compiler can tell addresses from other numbers (AGMEM-016).
    UIntPtr,
    /// `physaddr`: a physical memory address (kernel code). Kept apart from
    /// CPU (virtual) addresses: it converts to and from plain numbers, not
    /// to `virtaddr`, `uintptr` or pointers (AGMEM-016H).
    PhysAddr,
    /// `virtaddr`: a virtual (CPU) address, what `hw_read*`/`hw_write*` take.
    VirtAddr,
    /// `handle<T>`: a number naming a resource of kind T in a runtime table
    /// (a GPU tensor, a file, a statement). Not an address and not for
    /// arithmetic; handles of other kinds do not mix.
    Handle(Box<Type>),
    F32,
    F64,
    Bool,
    String,
    Bytes,
    List(Box<Type>),
    Vector,
    Matrix,
    Complex,
    Optional(Box<Type>),
    Void,
    Never,
    Unknown,
    Error,
    Struct(String),
    Enum(String),
    Function(FunctionType),
    /// `ptr<T>`, or `ptr` when the inner type is unknown, like `void*`.
    Pointer(Box<Type>),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FunctionType {
    pub params: Vec<Type>,
    pub ret: Box<Type>,
}

impl Type {
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(name: &str) -> Self {
        let normalized = name.trim();

        if let Some(inner) = Self::generic_argument(normalized, "array")
            .or_else(|| Self::generic_argument(normalized, "list"))
        {
            return Self::List(Box::new(Self::from_str(inner)));
        }

        if normalized == "ptr" {
            return Self::Pointer(Box::new(Self::Unknown));
        }
        if let Some(inner) = Self::generic_argument(normalized, "ptr") {
            return Self::Pointer(Box::new(Self::from_str(inner)));
        }

        if let Some(inner) = normalized.strip_suffix("[]") {
            return Self::List(Box::new(Self::from_str(inner)));
        }

        // `&T` and `&mut T` (parsed as borrowed<T>, borrowed_mut<T>) are T.
        for wrapper in ["borrowed_mut", "borrowed"] {
            if let Some(inner) = Self::generic_argument(normalized, wrapper) {
                return Self::from_str(inner);
            }
        }
        if let Some(inner) = Self::generic_argument(normalized, "handle") {
            return Self::Handle(Box::new(Self::handle_kind(inner)));
        }

        if let Some(inner) = Self::generic_argument(normalized, "optional") {
            return Self::Optional(Box::new(Self::from_str(inner)));
        }

        match normalized {
            "i8" => Self::I8,
            "i16" => Self::I16,
            "u8" => Self::U8,
            "u16" => Self::U16,
            "i32" => Self::I32,
            "i64" => Self::I64,
            "int" => Self::I64,
            "u32" => Self::U32,
            "u64" => Self::U64,
            "uintptr" => Self::UIntPtr,
            "physaddr" => Self::PhysAddr,
            "virtaddr" => Self::VirtAddr,
            "f32" => Self::F32,
            "f64" => Self::F64,
            "bool" => Self::Bool,
            "string" => Self::String,
            "bytes" => Self::Bytes,
            "array" | "list" => Self::List(Box::new(Self::Unknown)),
            "vector" => Self::Vector,
            "matrix" => Self::Matrix,
            "complex" => Self::Complex,
            "void" => Self::Void,
            "never" => Self::Never,
            _ => Self::Unknown,
        }
    }

    /// The kind of a handle: a type, or a name of its own (the resource).
    pub fn handle_kind(name: &str) -> Self {
        match Self::from_str(name) {
            Self::Unknown => Self::Struct(name.trim().to_string()),
            other => other,
        }
    }

    /// Whole numbers that stand for something that is not a plain number:
    /// addresses of a kind and handles.
    pub fn is_tagged_number(&self) -> bool {
        matches!(self, Self::PhysAddr | Self::VirtAddr | Self::Handle(_))
    }

    fn generic_argument<'a>(name: &'a str, constructor: &str) -> Option<&'a str> {
        let prefix = format!("{constructor}<");
        let inner = name.strip_prefix(&prefix)?.strip_suffix('>')?.trim();
        if inner.is_empty() {
            None
        } else {
            Some(inner)
        }
    }

    pub fn is_numeric(&self) -> bool {
        self.is_integer() || self.is_float()
    }

    pub fn is_integer(&self) -> bool {
        self.is_small_integer()
            || matches!(
                self,
                Self::I32
                    | Self::I64
                    | Self::U32
                    | Self::U64
                    | Self::UIntPtr
                    | Self::PhysAddr
                    | Self::VirtAddr
                    | Self::Handle(_)
            )
    }

    /// Whole numbers of 8 or 16 bits.
    pub fn is_small_integer(&self) -> bool {
        matches!(self, Self::I8 | Self::I16 | Self::U8 | Self::U16)
    }

    /// Lowest and highest value of a small integer type.
    pub fn small_integer_range(&self) -> Option<(i64, i64)> {
        Some(match self {
            Self::I8 => (-128, 127),
            Self::I16 => (-32768, 32767),
            Self::U8 => (0, 255),
            Self::U16 => (0, 65535),
            _ => return None,
        })
    }

    pub fn is_float(&self) -> bool {
        matches!(self, Self::F32 | Self::F64)
    }

    pub fn is_array(&self) -> bool {
        matches!(self, Self::List(_))
    }

    pub fn array_element(&self) -> Option<&Type> {
        match self {
            Self::List(inner) => Some(inner.as_ref()),
            _ => None,
        }
    }

    pub fn is_compatible(&self, other: &Self) -> bool {
        if self == &Self::Error || other == &Self::Error {
            return true;
        }
        if self == &Self::Unknown || other == &Self::Unknown {
            return true;
        }
        // Physical and virtual addresses and handles mix only with plain
        // numbers and with their own kind (a virtual address is a CPU
        // address, so it also mixes with `uintptr`).
        if self.is_tagged_number() || other.is_tagged_number() {
            return match (self, other) {
                (Self::Handle(a), Self::Handle(b)) => {
                    a == b || a.as_ref() == &Self::Unknown || b.as_ref() == &Self::Unknown
                }
                (a, b) if a == b => true,
                (Self::VirtAddr, Self::UIntPtr) | (Self::UIntPtr, Self::VirtAddr) => true,
                (a, b) => {
                    let plain =
                        |t: &Self| t.is_integer() && !t.is_tagged_number() && *t != Self::UIntPtr;
                    plain(a) || plain(b)
                }
            };
        }
        if self.is_integer() && other.is_integer() {
            return true;
        }
        if self.is_float() && other.is_float() {
            return true;
        }
        match (self, other) {
            (Self::List(left), Self::List(right)) => {
                left.as_ref() == &Self::Unknown
                    || right.as_ref() == &Self::Unknown
                    || left.is_compatible(right)
            }
            (Self::Optional(left), Self::Optional(right)) => {
                left.as_ref() == &Self::Unknown
                    || right.as_ref() == &Self::Unknown
                    || left.is_compatible(right)
            }
            (Self::Pointer(left), Self::Pointer(right)) => {
                left == right || left.as_ref() == &Self::Unknown || right.as_ref() == &Self::Unknown
            }
            // `null` as a function value.
            (Self::Function(_), Self::Pointer(inner))
            | (Self::Pointer(inner), Self::Function(_)) => inner.as_ref() == &Self::Unknown,
            (Self::Struct(left), Self::Struct(right)) => left == right,
            (Self::Enum(left), Self::Enum(right)) => left == right,
            _ => self == other,
        }
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::I8 => write!(f, "i8"),
            Self::I16 => write!(f, "i16"),
            Self::U8 => write!(f, "u8"),
            Self::U16 => write!(f, "u16"),
            Self::I32 => write!(f, "i32"),
            Self::I64 => write!(f, "i64"),
            Self::U32 => write!(f, "u32"),
            Self::U64 => write!(f, "u64"),
            Self::UIntPtr => write!(f, "uintptr"),
            Self::PhysAddr => write!(f, "physaddr"),
            Self::VirtAddr => write!(f, "virtaddr"),
            Self::Handle(kind) => write!(f, "handle<{kind}>"),
            Self::F32 => write!(f, "f32"),
            Self::F64 => write!(f, "f64"),
            Self::Bool => write!(f, "bool"),
            Self::String => write!(f, "string"),
            Self::Bytes => write!(f, "bytes"),
            Self::List(inner) => write!(f, "array<{}>", inner),
            Self::Vector => write!(f, "vector"),
            Self::Matrix => write!(f, "matrix"),
            Self::Complex => write!(f, "complex"),
            Self::Optional(inner) => write!(f, "optional<{}>", inner),
            Self::Pointer(inner) if inner.as_ref() == &Self::Unknown => write!(f, "ptr"),
            Self::Pointer(inner) => write!(f, "ptr<{inner}>"),
            Self::Void => write!(f, "void"),
            Self::Never => write!(f, "never"),
            Self::Unknown => write!(f, "unknown"),
            Self::Error => write!(f, "error"),
            Self::Struct(name) => write!(f, "{name}"),
            Self::Enum(name) => write!(f, "{name}"),
            Self::Function(func) => {
                write!(f, "(")?;
                for (i, p) in func.params.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}", p)?;
                }
                write!(f, ") -> {}", func.ret)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_native_array_aliases() {
        assert_eq!(Type::from_str("array"), Type::List(Box::new(Type::Unknown)));
        assert_eq!(Type::from_str("list"), Type::List(Box::new(Type::Unknown)));
        assert_eq!(
            Type::from_str("array<f64>"),
            Type::List(Box::new(Type::F64))
        );
        assert_eq!(Type::from_str("list<i64>"), Type::List(Box::new(Type::I64)));
        assert_eq!(Type::from_str("f64[]"), Type::List(Box::new(Type::F64)));
    }

    #[test]
    fn parses_nested_native_arrays() {
        assert_eq!(
            Type::from_str("array<array<f64>>"),
            Type::List(Box::new(Type::List(Box::new(Type::F64))))
        );
    }

    #[test]
    fn displays_arrays_using_agilang_native_syntax() {
        let ty = Type::List(Box::new(Type::I64));
        assert_eq!(ty.to_string(), "array<i64>");
    }

    #[test]
    fn unknown_arrays_accept_inferred_element_types() {
        let untyped = Type::List(Box::new(Type::Unknown));
        let typed = Type::List(Box::new(Type::F64));
        assert!(untyped.is_compatible(&typed));
    }
}
