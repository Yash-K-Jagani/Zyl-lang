//! Local inference helpers: literal typing, range checks (R3), and the
//! central "expected X, found Y" diagnostic (E2009). Inference never
//! crosses a function boundary (R15): every helper here works inside one
//! signature's environment.

use zyl_common::{Diagnostic, Fix, Span};
use zyl_lexer::TokenKind;

use crate::check::Checker;
use crate::intern::TyId;
use crate::ty::Ty;

impl<'g> Checker<'g> {
    pub fn is_int_ty(&self, id: TyId) -> bool {
        matches!(
            self.interner.get(id),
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

    pub fn is_numeric_ty(&self, id: TyId) -> bool {
        self.interner.get(id).is_numeric()
    }

    /// The generic `E2009` mismatch. `Error`/`Never` on either side is
    /// compatible (recovery and divergence), so this never cascades.
    pub fn expect_ty(&mut self, span: Span, found: TyId, expected: TyId) -> bool {
        if self.types_equal(found, expected) {
            return true;
        }
        let found_name = self.ty_name(found);
        let expected_name = self.ty_name(expected);
        let message = format!("expected `{expected_name}`, found `{found_name}`");
        // Bidirectional propagation can reach the same mismatch twice
        // (once inside a block/if, once at the call site); report it once.
        if self
            .diagnostics
            .iter()
            .any(|d| d.code.0 == "E2009" && d.primary.span == span && d.message == message)
        {
            return false;
        }
        self.diag("E2009", message, span);
        false
    }

    /// Range-check an integer literal value against an integral type.
    /// Returns false (and reports E2001 with both bounds) when out of range.
    pub fn check_int_range(
        &mut self,
        value: u128,
        signed_value: Option<i128>,
        span: Span,
        ty: TyId,
    ) -> bool {
        let Some((min, max)) = self.interner.get(ty).int_range() else {
            return true;
        };
        let out_of_range = match signed_value {
            Some(signed) => signed < min || (signed >= 0 && (signed as u128) > max),
            None => value > max,
        };
        if out_of_range {
            self.diagnostics.push(
                Diagnostic::error(
                    "E2001",
                    format!(
                        "integer literal is out of range for `{}` ({}..={})",
                        self.ty_name(ty),
                        min,
                        max
                    ),
                    span,
                )
                .with_primary_label("out of range")
                .with_help("choose a value in range, or a wider integer type"),
            );
            false
        } else {
            true
        }
    }

    /// Type an integer literal token in context. `expected` drives range
    /// checking; with no expected type the literal is `int`.
    pub fn type_int_literal(&mut self, text: &str, span: Span, expected: Option<TyId>) -> TyId {
        let Some(value) = zyl_lexer::literal::parse_int(text) else {
            return self.error_ty();
        };
        match expected {
            Some(exp) if self.is_error_ty(exp) => self.error_ty(),
            Some(exp) => {
                let exp_ty = self.interner.get(exp).clone();
                if exp_ty.is_error() {
                    return self.error_ty();
                }
                if exp_ty.int_range().is_some() {
                    self.check_int_range(value, None, span, exp);
                    exp
                } else {
                    let int_ty = self.interner.int_ty();
                    self.expect_ty(span, int_ty, exp);
                    self.error_ty()
                }
            }
            None => self.interner.int_ty(),
        }
    }

    /// Type a float literal token in context. Never silently narrowed.
    pub fn type_float_literal(&mut self, text: &str, span: Span, expected: Option<TyId>) -> TyId {
        let Some(value) = zyl_lexer::literal::parse_float(text) else {
            return self.error_ty();
        };
        match expected {
            Some(exp) if self.is_error_ty(exp) => self.error_ty(),
            Some(exp) => match self.interner.get(exp).clone() {
                Ty::Float => exp,
                Ty::F32 => {
                    if value.abs() > f32::MAX as f64 || !value.is_finite() {
                        self.diagnostics.push(
                            Diagnostic::error(
                                "E2001",
                                format!(
                                    "float literal is out of range for `f32` (-{}..={})",
                                    f32::MAX,
                                    f32::MAX
                                ),
                                span,
                            )
                            .with_primary_label("out of range"),
                        );
                    }
                    exp
                }
                _ => {
                    let float_ty = self.interner.float_ty();
                    self.expect_ty(span, float_ty, exp);
                    self.error_ty()
                }
            },
            None => self.interner.float_ty(),
        }
    }

    pub fn bool_ty_id(&mut self) -> TyId {
        self.interner.bool_ty()
    }

    pub fn never_ty(&mut self) -> TyId {
        self.interner.intern(Ty::Never)
    }
}

/// Token kind classification helper shared with expr.rs.
pub fn is_literal_token(kind: TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Int
            | TokenKind::Float
            | TokenKind::Char
            | TokenKind::Str
            | TokenKind::RawStr
            | TokenKind::ByteStr
    )
}

pub fn make_fix(
    description: String,
    span: Span,
    expected: impl Into<String>,
    replacement: String,
) -> Fix {
    Fix {
        description,
        edits: vec![zyl_common::Edit {
            span,
            expected: expected.into(),
            replacement,
        }],
    }
}
