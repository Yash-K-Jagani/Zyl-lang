//! Operator precedence, in one place.
//!
//! Binding powers are `(left, right)` pairs. A Pratt parser keeps consuming
//! operators while `left_bp > min_bp`, then parses the right-hand side with
//! `min_bp = right_bp`. Left-associative operators use `(n, n + 1)`,
//! right-associative `(n + 1, n)`.
//!
//! Order, loosest to tightest: assignment, range, `||`, `&&`, `|`, `^`, `&`,
//! equality, comparison, shift, `+ -`, `* / %`, cast `as`. Postfix operators
//! (call, field, index, `?`) bind tighter than everything here and are handled
//! separately in the expression parser.

use zyl_lexer::TokenKind;

/// Binding powers of a binary infix operator.
pub fn infix_binding(kind: TokenKind) -> Option<(u8, u8)> {
    Some(match kind {
        // Assignment is right-associative and the loosest operator.
        TokenKind::Eq
        | TokenKind::PlusEq
        | TokenKind::MinusEq
        | TokenKind::StarEq
        | TokenKind::SlashEq
        | TokenKind::PercentEq
        | TokenKind::AmpEq
        | TokenKind::PipeEq
        | TokenKind::CaretEq
        | TokenKind::ShlEq
        | TokenKind::ShrEq => (2, 1),
        TokenKind::DotDot | TokenKind::DotDotEq => (4, 3),
        TokenKind::PipePipe => (5, 6),
        TokenKind::AmpAmp => (7, 8),
        TokenKind::Pipe => (9, 10),
        TokenKind::Caret => (11, 12),
        TokenKind::Amp => (13, 14),
        TokenKind::EqEq | TokenKind::BangEq => (15, 16),
        TokenKind::Lt | TokenKind::LtEq | TokenKind::Gt | TokenKind::GtEq => (17, 18),
        TokenKind::Shl | TokenKind::Shr => (19, 20),
        TokenKind::Plus | TokenKind::Minus => (21, 22),
        TokenKind::Star | TokenKind::Slash | TokenKind::Percent => (23, 24),
        TokenKind::Keyword(zyl_lexer::Keyword::As) => (25, 26),
        _ => return None,
    })
}

/// Whether `kind` is an assignment operator (`=` or a compound form).
pub fn is_assignment(kind: TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Eq
            | TokenKind::PlusEq
            | TokenKind::MinusEq
            | TokenKind::StarEq
            | TokenKind::SlashEq
            | TokenKind::PercentEq
            | TokenKind::AmpEq
            | TokenKind::PipeEq
            | TokenKind::CaretEq
            | TokenKind::ShlEq
            | TokenKind::ShrEq
    )
}

/// Minimum binding power for a prefix-unary operand: `-x`, `!x`, `*p`, `&x`
/// and `~x` all bind tighter than every binary operator but looser than
/// postfix calls and fields, so `-a.b()` parses as `-(a.b())`.
pub const UNARY_BP: u8 = 27;

#[cfg(test)]
mod tests {
    use super::*;
    use zyl_lexer::TokenKind as T;

    #[test]
    fn binding_powers_increase_with_tightness() {
        let loose_to_tight = [
            T::Eq,
            T::DotDot,
            T::PipePipe,
            T::AmpAmp,
            T::Pipe,
            T::Caret,
            T::Amp,
            T::EqEq,
            T::Lt,
            T::Shl,
            T::Plus,
            T::Star,
        ];
        let mut previous = 0;
        for kind in loose_to_tight {
            let (left, _) = infix_binding(kind).expect("binary operator");
            assert!(
                left > previous,
                "{kind:?} should bind tighter than the previous operator"
            );
            previous = left;
        }
    }

    #[test]
    fn assignment_is_right_associative() {
        let (left, right) = infix_binding(T::Eq).expect("assignment");
        assert!(left > right);
        let (left, right) = infix_binding(T::Plus).expect("add");
        assert_eq!(right, left + 1, "addition is left-associative");
    }

    #[test]
    fn non_operators_have_no_binding_power() {
        assert_eq!(infix_binding(T::Semi), None);
        assert_eq!(infix_binding(T::Ident), None);
        assert!(is_assignment(T::PlusEq));
        assert!(!is_assignment(T::Plus));
    }
}
