//! Explicit conversion (`as`) validation and mismatch fixes.
//!
//! R1: there is no implicit conversion, so a mismatch diagnostic may
//! *suggest* the cast that fixes it — as a structured edit inserting
//! ` as T` — but the compiler never applies it silently. The fix names
//! the size direction when both sides are numeric.

use zyl_common::{Diagnostic, Span};

use crate::check::Checker;
use crate::intern::TyId;
use crate::ty::Ty;

impl<'g> Checker<'g> {
    /// Whether `from as to` is a legal explicit cast:
    /// numeric↔numeric, char→integral, integral→char, bool→integral, and
    /// `&T as &dyn Trait` / `&mut T as &mut dyn Trait` when `T` implements
    /// the trait (the one unsizing cast site — never implicit).
    pub fn cast_is_valid(&mut self, from: TyId, to: TyId) -> bool {
        if self.types_equal(from, to) {
            return true;
        }
        let (f, t) = (
            self.interner.get(from).clone(),
            self.interner.get(to).clone(),
        );
        if f.is_error() || t.is_error() {
            return true;
        }
        if f.is_numeric() && t.is_numeric() {
            return true;
        }
        if let (
            Ty::Ref {
                mutable: from_mut,
                inner: from_inner,
            },
            Ty::Ref {
                mutable: to_mut,
                inner: to_inner,
            },
        ) = (&f, &t)
            && from_mut == to_mut
            && let Ty::Dyn(trait_id, trait_args) = self.interner.get(*to_inner).clone()
        {
            return self.bound_satisfied(trait_id, &trait_args, *from_inner, 0);
        }
        // `value as Box<T>` (same type) and `value as Box<dyn Trait>`
        // (value moves to the heap; the explicit cast is the site).
        if let Ty::Adt(box_id, box_args) = &t
            && Some(*box_id) == self.prelude.get("Box").copied()
            && box_args.len() == 1
            && !matches!(f, Ty::Ref { .. } | Ty::Dyn(_, _))
        {
            return match self.interner.get(box_args[0]).clone() {
                Ty::Dyn(trait_id, trait_args) => {
                    self.bound_satisfied(trait_id, &trait_args, from, 0)
                }
                _ => self.types_equal(from, box_args[0]),
            };
        }
        matches!((&f, &t), (Ty::Char, _) if t.is_integral())
            || (f.is_integral_no_char() && matches!(t, Ty::Char))
            || (matches!(f, Ty::Bool) && t.is_integral())
            // Raw pointers convert among themselves and to/from references
            // (the safety gate lives at the inference site, not here), and
            // to/from integers in `unsafe` (addresses are observable: layout
            // probes and FFI shims).
            || matches!(
                (&f, &t),
                (Ty::Ref { .. }, Ty::RawPtr { .. })
                    | (Ty::RawPtr { .. }, Ty::Ref { .. })
                    | (Ty::RawPtr { .. }, Ty::RawPtr { .. })
            )
            || (matches!(f, Ty::RawPtr { .. }) && t.is_integral())
            || (f.is_integral() && matches!(t, Ty::RawPtr { .. }))
    }

    /// Build the E2002 diagnostic for a mismatched binary operation, with
    /// a cast fix when both sides are numeric.
    #[allow(clippy::too_many_arguments)]
    pub fn binary_mismatch(
        &mut self,
        op_text: &str,
        lhs: TyId,
        rhs: TyId,
        op_span: Span,
        lhs_span: Span,
        lhs_text: &str,
        line_col: (usize, usize),
    ) {
        let lhs_name = self.ty_name(lhs);
        let rhs_name = self.ty_name(rhs);
        let mut diagnostic = Diagnostic::error(
            "E2002",
            format!("cannot apply `{op_text}` to `{lhs_name}` and `{rhs_name}`"),
            op_span,
        )
        .with_primary_label("both operands must have the same type")
        .with_help("convert one side explicitly");
        if self.is_numeric_ty(lhs) && self.is_numeric_ty(rhs) {
            let direction = cast_direction(self, lhs, rhs);
            diagnostic.fix = Some(crate::infer::make_fix(
                format!(
                    "insert ` as {rhs_name}` after `{lhs_text}` at {}:{}",
                    line_col.0, line_col.1
                ),
                Span::empty(lhs_span.file, lhs_span.end),
                "",
                format!(" as {rhs_name}{direction}"),
            ));
            // The direction belongs in the help, not the inserted text:
            // keep the edit exactly ` as T` and state direction in help.
            if let Some(fix) = &mut diagnostic.fix {
                fix.edits[0].replacement = format!(" as {rhs_name}");
            }
            diagnostic.help = Some(format!("convert one side explicitly ({direction})"));
        }
        self.diagnostics.push(diagnostic);
    }
}

/// Human direction for a numeric cast, e.g. "widening" or "narrowing".
fn cast_direction(checker: &Checker, from: TyId, to: TyId) -> String {
    if checker.interner.get(from).is_float() || checker.interner.get(to).is_float() {
        return "numeric conversion".to_string();
    }
    let width = |id: TyId| match checker.interner.get(id) {
        Ty::I8 | Ty::U8 => 1,
        Ty::I16 | Ty::U16 => 2,
        Ty::I32 | Ty::U32 | Ty::F32 => 4,
        _ => 8,
    };
    let (fw, tw) = (width(from), width(to));
    if tw > fw {
        "widening".to_string()
    } else if tw < fw {
        "narrowing".to_string()
    } else {
        "same-width".to_string()
    }
}
