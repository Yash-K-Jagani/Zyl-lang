//! Canonical layout choices and token spacing.
//!
//! The formatter has one width rule: a bracketed list (fields, parameters,
//! arguments, variants, arms) stays on one line when its inline rendering
//! fits the configured width and contains no line comment; otherwise each
//! member gets its own indented line. Blocks always expand, except empty
//! ones. That single rule is what makes the output a fixed point: formatting
//! formatted text re-derives the same decisions from the same tree shape.

use zyl_lexer::TokenKind;

/// Formatting options. Defaults are the canonical choices: four-space
/// indent, 100-column width, no trailing whitespace.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FormatOptions {
    pub width: usize,
    pub indent_size: usize,
}

impl Default for FormatOptions {
    fn default() -> Self {
        Self {
            width: 100,
            indent_size: 4,
        }
    }
}

impl FormatOptions {
    pub fn indent_str(&self, level: usize) -> String {
        " ".repeat(level * self.indent_size)
    }

    pub fn fits(&self, level: usize, text_len: usize) -> bool {
        level * self.indent_size + text_len <= self.width
    }
}

/// Does a token of `kind` end a word (identifier, keyword, literal)?
pub fn is_word(kind: TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Ident
            | TokenKind::Keyword(_)
            | TokenKind::Primitive(_)
            | TokenKind::Label
            | TokenKind::Int
            | TokenKind::Float
            | TokenKind::Char
            | TokenKind::Str
            | TokenKind::RawStr
            | TokenKind::ByteStr
    )
}

/// Operator tokens that take a space on both sides in binary position.
pub fn is_binary_op(kind: TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Eq
            | TokenKind::EqEq
            | TokenKind::BangEq
            | TokenKind::Lt
            | TokenKind::LtEq
            | TokenKind::Gt
            | TokenKind::GtEq
            | TokenKind::Plus
            | TokenKind::Minus
            | TokenKind::Star
            | TokenKind::Slash
            | TokenKind::Percent
            | TokenKind::PlusEq
            | TokenKind::MinusEq
            | TokenKind::StarEq
            | TokenKind::SlashEq
            | TokenKind::PercentEq
            | TokenKind::Amp
            | TokenKind::AmpEq
            | TokenKind::Pipe
            | TokenKind::PipePipe
            | TokenKind::PipeEq
            | TokenKind::Caret
            | TokenKind::CaretEq
            | TokenKind::Shl
            | TokenKind::Shr
            | TokenKind::ShlEq
            | TokenKind::ShrEq
            | TokenKind::Arrow
            | TokenKind::FatArrow
            | TokenKind::Keyword(zyl_lexer::Keyword::As)
    )
}
