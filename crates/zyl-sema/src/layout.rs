//! Layout queries. Phase 3 needs only sizes for arrays and literal-range
//! sanity; full layout (alignment, niches) arrives with MIR in Phase 4.

use crate::intern::{Interner, TyId};
use crate::ty::Ty;

/// Size in bytes, or `None` for unsized / not-yet-laid-out types.
pub fn size_of(interner: &Interner, id: TyId) -> Option<u64> {
    Some(match interner.get(id) {
        Ty::Bool | Ty::I8 | Ty::U8 => 1,
        Ty::I16 | Ty::U16 => 2,
        Ty::I32 | Ty::U32 | Ty::F32 => 4,
        Ty::Int | Ty::U64 | Ty::Float => 8,
        Ty::I128 | Ty::U128 => 16,
        Ty::Char => 4,
        Ty::Unit | Ty::Never | Ty::Error => 0,
        Ty::Ref { .. } | Ty::RawPtr { .. } => 8,
        Ty::String => 24, // ptr + len + capacity (Phase 4 will confirm)
        Ty::Str | Ty::Slice(_) => return None,
        Ty::Tuple(elems) => {
            let mut total = 0u64;
            for elem in elems {
                total += size_of(interner, *elem)?;
            }
            total
        }
        Ty::Array(elem, count) => size_of(interner, *elem)?.checked_mul(*count)?,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ty::Ty;

    #[test]
    fn primitive_sizes() {
        let mut interner = Interner::default();
        let int = interner.prim(Ty::Int);
        assert_eq!(size_of(&interner, int), Some(8));
        let u8t = interner.prim(Ty::U8);
        assert_eq!(size_of(&interner, u8t), Some(1));
        let arr = interner.intern(Ty::Array(u8t, 4));
        assert_eq!(size_of(&interner, arr), Some(4));
        let slice = interner.intern(Ty::Slice(u8t));
        assert_eq!(size_of(&interner, slice), None);
    }
}
