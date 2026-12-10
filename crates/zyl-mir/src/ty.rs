//! MIR types. These mirror sema types one-to-one (conversion is in
//! `lower.rs`); carrying the ADT name keeps printed MIR readable and the
//! print/parse round-trip independent of a global registry.

use std::fmt;

use zyl_sema::ty::{AdtId, TraitId};

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum MirTy {
    Bool,
    I8,
    I16,
    I32,
    /// i64, the index type.
    Int,
    I128,
    U8,
    U16,
    U32,
    U64,
    U128,
    Float,
    F32,
    Char,
    Str,
    String,
    Unit,
    Never,
    Error,
    Tuple(Vec<MirTy>),
    Array(Box<MirTy>, u64),
    Slice(Box<MirTy>),
    Ref {
        mutable: bool,
        inner: Box<MirTy>,
    },
    RawPtr {
        mutable: bool,
        inner: Box<MirTy>,
    },
    Adt {
        id: AdtId,
        name: String,
        args: Vec<MirTy>,
    },
    Fn(Vec<MirTy>, Box<MirTy>),
    /// `dyn Trait<args>` — a fat pointer (data + vtable).
    Dyn {
        trait_id: TraitId,
        name: String,
        args: Vec<MirTy>,
    },
    /// The i-th type parameter of the enclosing generic item. Only appears
    /// in templates used for inference at call sites; instantiated MIR
    /// never contains one.
    Param(u32),
}

impl MirTy {
    pub fn is_error(&self) -> bool {
        matches!(self, MirTy::Error)
    }

    pub fn is_never(&self) -> bool {
        matches!(self, MirTy::Never)
    }

    pub fn is_float(&self) -> bool {
        matches!(self, MirTy::Float | MirTy::F32)
    }

    pub fn is_integral(&self) -> bool {
        matches!(
            self,
            MirTy::I8
                | MirTy::I16
                | MirTy::I32
                | MirTy::Int
                | MirTy::I128
                | MirTy::U8
                | MirTy::U16
                | MirTy::U32
                | MirTy::U64
                | MirTy::U128
                | MirTy::Char
        )
    }

    pub fn is_integral_no_char(&self) -> bool {
        matches!(
            self,
            MirTy::I8
                | MirTy::I16
                | MirTy::I32
                | MirTy::Int
                | MirTy::I128
                | MirTy::U8
                | MirTy::U16
                | MirTy::U32
                | MirTy::U64
                | MirTy::U128
        )
    }

    pub fn is_signed(&self) -> bool {
        matches!(
            self,
            MirTy::I8 | MirTy::I16 | MirTy::I32 | MirTy::Int | MirTy::I128
        )
    }

    pub fn bits(&self) -> u32 {
        match self {
            MirTy::Bool | MirTy::I8 | MirTy::U8 => 8,
            MirTy::I16 | MirTy::U16 => 16,
            MirTy::I32 | MirTy::U32 | MirTy::F32 | MirTy::Char => 32,
            MirTy::Int | MirTy::U64 | MirTy::Float => 64,
            MirTy::I128 | MirTy::U128 => 128,
            _ => 0,
        }
    }

    /// Inclusive range for integer/char types as `(min, max)`.
    pub fn int_range(&self) -> Option<(i128, u128)> {
        Some(match self {
            MirTy::I8 => (i8::MIN as i128, i8::MAX as u128),
            MirTy::I16 => (i16::MIN as i128, i16::MAX as u128),
            MirTy::I32 => (i32::MIN as i128, i32::MAX as u128),
            MirTy::Int => (i64::MIN as i128, i64::MAX as u128),
            MirTy::I128 => (i128::MIN, i128::MAX as u128),
            MirTy::U8 => (0, u8::MAX as u128),
            MirTy::U16 => (0, u16::MAX as u128),
            MirTy::U32 => (0, u32::MAX as u128),
            MirTy::U64 => (0, u64::MAX as u128),
            MirTy::U128 => (0, u128::MAX),
            MirTy::Char => (0, 0x10FFFF),
            _ => return None,
        })
    }

    pub fn adt(&self) -> Option<(AdtId, &[MirTy])> {
        match self {
            MirTy::Adt { id, args, .. } => Some((*id, args)),
            _ => None,
        }
    }

    /// Unwrap one reference layer.
    pub fn deref_ref(&self) -> &MirTy {
        match self {
            MirTy::Ref { inner, .. } | MirTy::RawPtr { inner, .. } => inner,
            other => other,
        }
    }

    /// Replace type parameters by index with concrete types.
    pub fn substitute(&self, subst: &[MirTy]) -> MirTy {
        match self {
            MirTy::Param(index) => subst.get(*index as usize).cloned().unwrap_or(MirTy::Error),
            MirTy::Tuple(elems) => {
                MirTy::Tuple(elems.iter().map(|elem| elem.substitute(subst)).collect())
            }
            MirTy::Array(elem, count) => MirTy::Array(Box::new(elem.substitute(subst)), *count),
            MirTy::Slice(elem) => MirTy::Slice(Box::new(elem.substitute(subst))),
            MirTy::Ref { mutable, inner } => MirTy::Ref {
                mutable: *mutable,
                inner: Box::new(inner.substitute(subst)),
            },
            MirTy::RawPtr { mutable, inner } => MirTy::RawPtr {
                mutable: *mutable,
                inner: Box::new(inner.substitute(subst)),
            },
            MirTy::Adt { id, name, args } => MirTy::Adt {
                id: *id,
                name: name.clone(),
                args: args.iter().map(|arg| arg.substitute(subst)).collect(),
            },
            MirTy::Fn(params, ret) => MirTy::Fn(
                params.iter().map(|param| param.substitute(subst)).collect(),
                Box::new(ret.substitute(subst)),
            ),
            MirTy::Dyn {
                trait_id,
                name,
                args,
            } => MirTy::Dyn {
                trait_id: *trait_id,
                name: name.clone(),
                args: args.iter().map(|arg| arg.substitute(subst)).collect(),
            },
            other => other.clone(),
        }
    }

    /// Whether the type mentions a type parameter.
    pub fn has_param(&self) -> bool {
        match self {
            MirTy::Param(_) => true,
            MirTy::Tuple(elems) => elems.iter().any(MirTy::has_param),
            MirTy::Array(elem, _) | MirTy::Slice(elem) => elem.has_param(),
            MirTy::Ref { inner, .. } | MirTy::RawPtr { inner, .. } => inner.has_param(),
            MirTy::Adt { args, .. } => args.iter().any(MirTy::has_param),
            MirTy::Fn(params, ret) => params.iter().any(MirTy::has_param) || ret.has_param(),
            MirTy::Dyn { args, .. } => args.iter().any(MirTy::has_param),
            _ => false,
        }
    }
}

impl fmt::Display for MirTy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MirTy::Bool => write!(f, "bool"),
            MirTy::I8 => write!(f, "i8"),
            MirTy::I16 => write!(f, "i16"),
            MirTy::I32 => write!(f, "i32"),
            MirTy::Int => write!(f, "int"),
            MirTy::I128 => write!(f, "i128"),
            MirTy::U8 => write!(f, "u8"),
            MirTy::U16 => write!(f, "u16"),
            MirTy::U32 => write!(f, "u32"),
            MirTy::U64 => write!(f, "u64"),
            MirTy::U128 => write!(f, "u128"),
            MirTy::Float => write!(f, "float"),
            MirTy::F32 => write!(f, "f32"),
            MirTy::Char => write!(f, "char"),
            MirTy::Str => write!(f, "str"),
            MirTy::String => write!(f, "string"),
            MirTy::Unit => write!(f, "()"),
            MirTy::Never => write!(f, "!"),
            MirTy::Error => write!(f, "_"),
            MirTy::Tuple(elems) => {
                write!(f, "(")?;
                for (index, elem) in elems.iter().enumerate() {
                    if index > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{elem}")?;
                }
                write!(f, ")")
            }
            MirTy::Array(elem, count) => write!(f, "[{elem}; {count}]"),
            MirTy::Slice(elem) => write!(f, "[{elem}]"),
            MirTy::Ref { mutable, inner } => {
                if *mutable {
                    write!(f, "&mut {inner}")
                } else {
                    write!(f, "&{inner}")
                }
            }
            MirTy::RawPtr { mutable, inner } => {
                let kw = if *mutable { "*mut " } else { "*const " };
                write!(f, "{kw}{inner}")
            }
            MirTy::Adt { name, args, .. } => {
                if args.is_empty() {
                    write!(f, "{name}")
                } else {
                    write!(f, "{name}<")?;
                    for (index, arg) in args.iter().enumerate() {
                        if index > 0 {
                            write!(f, ", ")?;
                        }
                        write!(f, "{arg}")?;
                    }
                    write!(f, ">")
                }
            }
            MirTy::Fn(params, ret) => {
                write!(f, "fn(")?;
                for (index, param) in params.iter().enumerate() {
                    if index > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{param}")?;
                }
                write!(f, ") -> {ret}")
            }
            MirTy::Dyn {
                trait_id,
                name,
                args,
            } => {
                write!(f, "dyn {name}@{}", trait_id.0)?;
                if !args.is_empty() {
                    write!(f, "<")?;
                    for (index, arg) in args.iter().enumerate() {
                        if index > 0 {
                            write!(f, ", ")?;
                        }
                        write!(f, "{arg}")?;
                    }
                    write!(f, ">")?;
                }
                Ok(())
            }
            MirTy::Param(index) => write!(f, "${index}"),
        }
    }
}

/// A field/variant payload: concrete, or the enclosing ADT's i-th generic.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum PayloadTy {
    Concrete(MirTy),
    Generic(usize),
}

impl PayloadTy {
    pub fn instantiate(&self, args: &[MirTy]) -> MirTy {
        match self {
            // Concrete payloads may still mention the enclosing parameters
            // (e.g. a field whose type is a generic struct).
            PayloadTy::Concrete(ty) => {
                if args.is_empty() {
                    ty.clone()
                } else {
                    ty.substitute(args)
                }
            }
            PayloadTy::Generic(index) => args.get(*index).cloned().unwrap_or(MirTy::Error),
        }
    }
}
