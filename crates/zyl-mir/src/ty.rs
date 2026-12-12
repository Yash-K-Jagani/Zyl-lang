//! MIR types. These mirror sema types one-to-one (conversion is in
//! `lower.rs`); carrying the ADT name keeps printed MIR readable and the
//! print/parse round-trip independent of a global registry.

use std::fmt;

use zyl_sema::ty::{AdtId, TraitId};

use crate::block::{AdtKind, Program};

/// `(size, align)` of a MIR type under the platform ABI, mirroring
/// codegen's LLVM struct layout exactly (natural alignment, trailing
/// padding; enums are `{i8, [max_payload]}`). Used by the interpreter
/// for `std::mem::size_of`/`align_of`.
pub fn layout_of(program: &Program, ty: &MirTy) -> (u64, u64) {
    fn pad_up(offset: u64, align: u64) -> u64 {
        offset.div_ceil(align.max(1)) * align.max(1)
    }
    fn seq_layout(program: &Program, fields: &[MirTy], depth: usize) -> (u64, u64) {
        let mut offset = 0u64;
        let mut align = 1u64;
        for field in fields {
            let (size, field_align) = layout_inner(program, field, depth + 1);
            align = align.max(field_align);
            offset = pad_up(offset, field_align) + size;
        }
        (pad_up(offset, align), align)
    }
    fn layout_inner(program: &Program, ty: &MirTy, depth: usize) -> (u64, u64) {
        if depth > 32 {
            return (8, 8);
        }
        match ty {
            MirTy::Bool | MirTy::I8 | MirTy::U8 => (1, 1),
            MirTy::I16 | MirTy::U16 => (2, 2),
            MirTy::I32 | MirTy::U32 | MirTy::F32 | MirTy::Char => (4, 4),
            MirTy::Int | MirTy::U64 | MirTy::Float => (8, 8),
            MirTy::I128 | MirTy::U128 => (16, 16),
            MirTy::Unit | MirTy::Never | MirTy::Error => (0, 1),
            MirTy::Ref { .. } | MirTy::RawPtr { .. } | MirTy::Fn(..) => (8, 8),
            MirTy::Str | MirTy::Slice(_) => (16, 8),
            MirTy::String => (24, 8),
            MirTy::Dyn { .. } => (16, 8),
            // Projections are resolved during lowering; an unresolved
            // one only reaches layout in error recovery.
            MirTy::Projection { .. } => (8, 8),
            MirTy::Tuple(elems) => seq_layout(program, elems, depth),
            MirTy::Array(elem, count) => {
                let (size, align) = layout_inner(program, elem, depth + 1);
                (pad_up(size, align).saturating_mul(*count), align)
            }
            MirTy::Adt { id, name, args } => {
                let Some(def) = program.adt(*id) else {
                    return (8, 8);
                };
                match def.kind {
                    AdtKind::Struct => {
                        let fields = Program::instantiate(&def.fields, args);
                        seq_layout(program, &fields, depth)
                    }
                    AdtKind::Opaque => match name.as_str() {
                        "Vec" | "Map" => (24, 8),
                        // (arena, buffer, len, cap)
                        "ArenaVec" => (32, 8),
                        "Box" => match args.first() {
                            Some(MirTy::Dyn { .. }) => (16, 8),
                            _ => (8, 8),
                        },
                        "Range" => {
                            let elem = args.first().cloned().unwrap_or(MirTy::Int);
                            let (size, align) = layout_inner(program, &elem, depth + 1);
                            (pad_up(size, align) * 2, align)
                        }
                        _ => (16, 8),
                    },
                    AdtKind::Enum => {
                        let mut max_payload = 0u64;
                        for variant in &def.variants {
                            let fields = Program::instantiate(&variant.fields, args);
                            let (size, _) = seq_layout(program, &fields, depth);
                            max_payload = max_payload.max(size);
                        }
                        (1 + max_payload, 1)
                    }
                }
            }
            MirTy::Param(_) => (8, 8),
        }
    }
    layout_inner(program, ty, 0)
}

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
    /// Associated-type projection template `Base::Assoc`; the lowerer
    /// resolves it once `Base` is concrete. Instantiated MIR never
    /// contains one.
    Projection {
        base: Box<MirTy>,
        trait_id: TraitId,
        assoc: String,
    },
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
            MirTy::Projection {
                base,
                trait_id,
                assoc,
            } => MirTy::Projection {
                base: Box::new(base.substitute(subst)),
                trait_id: *trait_id,
                assoc: assoc.clone(),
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
            MirTy::Projection { base, .. } => base.has_param(),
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
            MirTy::Projection { base, assoc, .. } => write!(f, "{base}::{assoc}"),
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
