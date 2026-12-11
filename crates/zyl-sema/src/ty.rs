//! Types. `int` is the only spelling of i64 and `float` the only spelling
//! of f64: there is no separate `Ty::I64` or `Ty::F64` variant, by
//! construction (plan Task 2, Step 2).

use crate::intern::TyId;

/// An algebraic type identity: two definitions named `Point` in different
/// modules (or the same module, rejected as a duplicate) are different
/// types even with identical fields, because identity is the definition.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct AdtId(pub u32);

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct TraitId(pub u32);

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Ty {
    Bool,
    /// i64. The index type.
    Int,
    I8,
    I16,
    I32,
    I128,
    U8,
    U16,
    U32,
    U64,
    U128,
    /// f64.
    Float,
    F32,
    Char,
    /// Borrowed UTF-8 slice (`str`); only appears behind a reference in
    /// well-formed types, but is its own type so `&str` prints correctly.
    Str,
    String,
    Tuple(Vec<TyId>),
    Array(TyId, u64),
    Slice(TyId),
    Ref {
        mutable: bool,
        inner: TyId,
    },
    RawPtr {
        mutable: bool,
        inner: TyId,
    },
    Adt(AdtId, Vec<TyId>),
    /// `dyn Trait<args>` — a fat pointer (data + vtable); only sensibly
    /// used behind a reference.
    Dyn(TraitId, Vec<TyId>),
    /// The i-th type parameter of the enclosing generic item.
    Param(u32),
    /// Associated-type projection `Base::Assoc` (trait fully applied):
    /// unresolved while `Base` is itself a parameter; substitution
    /// with a concrete base resolves it through the trait impl.
    Projection {
        base: TyId,
        trait_id: TraitId,
        assoc: String,
    },
    Fn(Vec<TyId>, TyId),
    Unit,
    /// The type of diverging expressions (`loop {}`, `break`, `return`).
    Never,
    /// A recovery type: compatible with everything, so one mistake stays
    /// one diagnostic instead of cascading through every use.
    Error,
}

impl Ty {
    pub fn is_error(&self) -> bool {
        matches!(self, Ty::Error)
    }

    pub fn is_integral(&self) -> bool {
        matches!(
            self,
            Ty::Int
                | Ty::I8
                | Ty::I16
                | Ty::I32
                | Ty::I128
                | Ty::U8
                | Ty::U16
                | Ty::U32
                | Ty::U64
                | Ty::U128
                | Ty::Char
        )
    }

    pub fn is_float(&self) -> bool {
        matches!(self, Ty::Float | Ty::F32)
    }

    pub fn is_numeric(&self) -> bool {
        self.is_integral_no_char() || self.is_float()
    }

    pub fn is_integral_no_char(&self) -> bool {
        matches!(
            self,
            Ty::Int
                | Ty::I8
                | Ty::I16
                | Ty::I32
                | Ty::I128
                | Ty::U8
                | Ty::U16
                | Ty::U32
                | Ty::U64
                | Ty::U128
        )
    }

    /// Inclusive `(min, max)` for integer types, for literal range checks.
    pub fn int_range(&self) -> Option<(i128, u128)> {
        Some(match self {
            Ty::Int => (i64::MIN as i128, i64::MAX as u128),
            Ty::I8 => (i8::MIN as i128, i8::MAX as u128),
            Ty::I16 => (i16::MIN as i128, i16::MAX as u128),
            Ty::I32 => (i32::MIN as i128, i32::MAX as u128),
            Ty::I128 => (i128::MIN, i128::MAX as u128),
            Ty::U8 => (0, u8::MAX as u128),
            Ty::U16 => (0, u16::MAX as u128),
            Ty::U32 => (0, u32::MAX as u128),
            Ty::U64 => (0, u64::MAX as u128),
            Ty::U128 => (0, u128::MAX),
            Ty::Char => (0, 0x10FFFF),
            _ => return None,
        })
    }

    /// Primitive spelling (`int`, `f32`, ...), or `None` for compound types.
    pub fn primitive_name(&self) -> Option<&'static str> {
        Some(match self {
            Ty::Bool => "bool",
            Ty::Int => "int",
            Ty::I8 => "i8",
            Ty::I16 => "i16",
            Ty::I32 => "i32",
            Ty::I128 => "i128",
            Ty::U8 => "u8",
            Ty::U16 => "u16",
            Ty::U32 => "u32",
            Ty::U64 => "u64",
            Ty::U128 => "u128",
            Ty::Float => "float",
            Ty::F32 => "f32",
            Ty::Char => "char",
            Ty::Str => "str",
            Ty::String => "string",
            Ty::Unit => "()",
            Ty::Never => "!",
            Ty::Error => "_",
            _ => return None,
        })
    }
}
