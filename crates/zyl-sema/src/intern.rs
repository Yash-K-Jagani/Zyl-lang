//! Type interning: one `TyId` per distinct type, so equality is an integer
//! compare and types can live in hash maps cheaply.

use std::collections::HashMap;

use crate::ty::Ty;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct TyId(pub u32);

pub const ERROR: TyId = TyId(0);
pub const UNIT_INTERNED: TyId = TyId(1);

#[derive(Debug)]
pub struct Interner {
    tys: Vec<Ty>,
    map: HashMap<Ty, TyId>,
}

impl Default for Interner {
    fn default() -> Self {
        let mut interner = Self {
            tys: Vec::new(),
            map: HashMap::new(),
        };
        // Slot 0 and 1 are fixed so `ERROR` / `UNIT_INTERNED` are meaningful.
        interner.intern(Ty::Error);
        interner.intern(Ty::Unit);
        interner
    }
}

impl Interner {
    pub fn intern(&mut self, ty: Ty) -> TyId {
        if let Some(id) = self.map.get(&ty) {
            return *id;
        }
        let id = TyId(self.tys.len() as u32);
        self.map.insert(ty.clone(), id);
        self.tys.push(ty);
        id
    }

    pub fn get(&self, id: TyId) -> &Ty {
        &self.tys[id.0 as usize]
    }

    pub fn error(&self) -> TyId {
        ERROR
    }

    pub fn unit(&self) -> TyId {
        UNIT_INTERNED
    }

    pub fn bool_ty(&mut self) -> TyId {
        self.intern(Ty::Bool)
    }

    pub fn int_ty(&mut self) -> TyId {
        self.intern(Ty::Int)
    }

    pub fn float_ty(&mut self) -> TyId {
        self.intern(Ty::Float)
    }

    pub fn prim(&mut self, ty: Ty) -> TyId {
        self.intern(ty)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ty::Ty;

    #[test]
    fn equal_types_intern_to_the_same_id() {
        let mut interner = Interner::default();
        let a = interner.intern(Ty::Tuple(vec![TyId(2), TyId(2)]));
        let b = interner.intern(Ty::Tuple(vec![TyId(2), TyId(2)]));
        assert_eq!(a, b);
        let c = interner.intern(Ty::Tuple(vec![TyId(2)]));
        assert_ne!(a, c);
    }
}
