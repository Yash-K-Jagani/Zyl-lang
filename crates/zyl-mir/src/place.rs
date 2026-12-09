//! Places and locals. Every value in MIR lives in a local or is reached
//! from one through explicit field/index/deref steps — no implicit
//! temporaries (plan Task 1).

use std::fmt;

use zyl_common::Span;

use crate::ty::MirTy;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct LocalId(pub u32);

#[derive(Clone, PartialEq, Debug)]
pub struct LocalDef {
    pub id: LocalId,
    pub name: String,
    pub ty: MirTy,
    pub mutable: bool,
    pub span: Span,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Place {
    Local(LocalId),
    Field(Box<Place>, usize),
    Index(Box<Place>, LocalId),
    Deref(Box<Place>),
}

impl Place {
    pub fn local(id: LocalId) -> Self {
        Place::Local(id)
    }

    pub fn root(&self) -> LocalId {
        match self {
            Place::Local(id) => *id,
            Place::Field(base, _) | Place::Index(base, _) | Place::Deref(base) => base.root(),
        }
    }
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Place::Local(id) => write!(f, "_{}", id.0),
            Place::Field(base, index) => write!(f, "{base}.{index}"),
            Place::Index(base, index) => write!(f, "{base}[_{}]", index.0),
            Place::Deref(base) => write!(f, "*{base}"),
        }
    }
}
