//! The lexer: UTF-8 bytes in, a lossless token stream and diagnostics out.
//!
//! Every byte of the source belongs to exactly one token, including
//! whitespace and comments. Concatenating `token.text(source)` over the stream
//! reproduces the input, which is what makes the formatter round-trip.

use zyl_common::{Diagnostic, FileId, Span};

use crate::literal;
use crate::token::{Token, TokenKind, kind_of_ident};

/// A character that can start no token.
pub const E_INVALID_CHAR: &str = "E0002";
/// A string literal is not closed before the end of its line or the file.
pub const E_UNTERMINATED_STRING: &str = "E0003";
/// A character literal is not closed.
pub const E_UNTERMINATED_CHAR: &str = "E0004";
/// A block comment is not closed.
pub const E_UNTERMINATED_COMMENT: &str = "E0005";
/// A numeric literal is malformed: no digits, or a misplaced `_`.
pub const E_MALFORMED_NUMBER: &str = "E0006";
/// An escape sequence is not one the language defines.
pub const E_INVALID_ESCAPE: &str = "E0007";
/// A `\u{...}` escape is malformed or not a Unicode scalar value.
pub const E_INVALID_UNICODE_ESCAPE: &str = "E0008";
/// A non-ASCII character appears in an identifier (rule R14).
pub const E_NON_ASCII_IDENT: &str = "E0009";
/// A digit is not valid in the literal's base.
pub const E_INVALID_DIGIT: &str = "E0010";
/// A string interpolation `${` is not closed.
pub const E_UNCLOSED_INTERPOLATION: &str = "E0011";
/// A character literal does not contain exactly one character.
pub const E_CHAR_ARITY: &str = "E0012";
/// A raw string literal is not closed.
pub const E_UNTERMINATED_RAW_STRING: &str = "E0013";

/// Tokenize a whole file. The last token is always [`TokenKind::Eof`].
pub fn lex(source: &str, file: FileId) -> (Vec<Token>, Vec<Diagnostic>) {
    Lexer::new(source, file).run()
}

struct Lexer<'a> {
    source: &'a str,
    bytes: &'a [u8],
    file: FileId,
    pos: usize,
    tokens: Vec<Token>,
    diagnostics: Vec<Diagnostic>,
}

impl<'a> Lexer<'a> {
    fn new(source: &'a str, file: FileId) -> Self {
        Self {
            source,
            bytes: source.as_bytes(),
            file,
            pos: 0,
            tokens: Vec::new(),
            diagnostics: Vec::new(),
        }
    }

    fn run(mut self) -> (Vec<Token>, Vec<Diagnostic>) {
        while self.pos < self.bytes.len() {
            self.next_token();
        }
        let end = self.pos as u32;
        self.tokens
            .push(Token::new(TokenKind::Eof, Span::empty(self.file, end)));
        (self.tokens, self.diagnostics)
    }

    fn next_token(&mut self) {
        let byte = self.bytes[self.pos];
        match byte {
            b' ' | b'\t' | b'\r' | b'\n' | 0x0b | 0x0c => self.whitespace(),
            b'/' if self.peek_at(1) == Some(b'/') => self.line_comment(),
            b'/' if self.peek_at(1) == Some(b'*') => self.block_comment(),
            b'"' => self.string(),
            b'\'' if self.label_prefix().is_some() => self.label(),
            b'\'' => self.char_literal(),
            b'r' | b'b' if self.raw_prefix().is_some() => self.raw_string(),
            b'b' if self.peek_at(1) == Some(b'"') => self.byte_string(),
            b'0'..=b'9' => self.number(),
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => self.ident(),
            0xef if self.pos == 0 && self.source.starts_with('\u{FEFF}') => self.whitespace(),
            byte if byte >= 0x80 => self.non_ascii(),
            _ => self.punctuation(),
        }
    }

    // -- primitives -------------------------------------------------------

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos + offset).copied()
    }

    fn at_end(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    /// Consume one Unicode scalar value. Only call when not at the end.
    fn advance_char(&mut self) -> char {
        let ch = self.source[self.pos..]
            .chars()
            .next()
            .expect("advance_char called at end of file");
        self.pos += ch.len_utf8();
        ch
    }

    fn push(&mut self, kind: TokenKind, start: usize) {
        self.tokens
            .push(Token::new(kind, self.span(start, self.pos)));
    }

    fn span(&self, start: usize, end: usize) -> Span {
        Span::new(self.file, start as u32, end as u32)
    }

    fn error(
        &mut self,
        code: &'static str,
        message: impl Into<String>,
        start: usize,
        end: usize,
    ) -> &mut Diagnostic {
        self.diagnostics
            .push(Diagnostic::error(code, message, self.span(start, end)));
        self.diagnostics.last_mut().expect("just pushed")
    }

    fn hashes_follow(&self, mut at: usize, count: usize) -> bool {
        for _ in 0..count {
            if self.bytes.get(at) != Some(&b'#') {
                return false;
            }
            at += 1;
        }
        true
    }

    // -- trivia -----------------------------------------------------------

    fn whitespace(&mut self) {
        let start = self.pos;
        while let Some(byte) = self.peek() {
            if matches!(byte, b' ' | b'\t' | b'\r' | b'\n' | 0x0b | 0x0c) {
                self.pos += 1;
            } else if self.pos == start && self.source[self.pos..].starts_with('\u{FEFF}') {
                self.advance_char();
            } else {
                break;
            }
        }
        self.push(TokenKind::Whitespace, start);
    }

    fn line_comment(&mut self) {
        let start = self.pos;
        while let Some(byte) = self.peek() {
            if byte == b'\n' || byte == b'\r' {
                break;
            }
            if byte >= 0x80 {
                self.advance_char();
            } else {
                self.pos += 1;
            }
        }
        let is_doc = self.bytes[start..self.pos].starts_with(b"///")
            && !self.bytes[start..self.pos].starts_with(b"////");
        self.push(
            if is_doc {
                TokenKind::DocComment
            } else {
                TokenKind::LineComment
            },
            start,
        );
    }

    fn block_comment(&mut self) {
        let start = self.pos;
        let closed = self.skip_block_comment_body();
        if !closed {
            self.error(
                E_UNTERMINATED_COMMENT,
                "unterminated block comment",
                start,
                self.pos,
            )
            .set_help("add `*/` to close the comment; block comments nest");
        }
        self.push(TokenKind::BlockComment, start);
    }

    /// Scan a (possibly nested) block comment starting at `/*`. Returns
    /// whether it found the closing `*/`.
    fn skip_block_comment_body(&mut self) -> bool {
        self.pos += 2;
        let mut depth = 1usize;
        while !self.at_end() {
            if self.bytes[self.pos..].starts_with(b"/*") {
                depth += 1;
                self.pos += 2;
            } else if self.bytes[self.pos..].starts_with(b"*/") {
                depth -= 1;
                self.pos += 2;
                if depth == 0 {
                    return true;
                }
            } else if self.bytes[self.pos] >= 0x80 {
                self.advance_char();
            } else {
                self.pos += 1;
            }
        }
        false
    }

    // -- identifiers ------------------------------------------------------

    fn ident(&mut self) {
        let start = self.pos;
        while let Some(byte) = self.peek() {
            if byte.is_ascii_alphanumeric() || byte == b'_' {
                self.pos += 1;
            } else if byte >= 0x80 {
                let ch = self.source[self.pos..].chars().next().expect("in bounds");
                if ch.is_alphanumeric() {
                    self.error(
                        E_NON_ASCII_IDENT,
                        format!("non-ASCII character `{ch}` in an identifier"),
                        self.pos,
                        self.pos + ch.len_utf8(),
                    )
                    .set_help("identifiers are ASCII: `A-Z`, `a-z`, `0-9`, `_`");
                    self.advance_char();
                } else {
                    break;
                }
            } else {
                break;
            }
        }
        let text = &self.source[start..self.pos];
        self.push(kind_of_ident(text), start);
    }

    fn non_ascii(&mut self) {
        let start = self.pos;
        let ch = self.source[self.pos..].chars().next().expect("in bounds");
        if ch.is_alphanumeric() {
            self.error(
                E_NON_ASCII_IDENT,
                format!("identifier cannot start with `{ch}`"),
                start,
                start + ch.len_utf8(),
            )
            .set_help("identifiers are ASCII: `A-Z`, `a-z`, `0-9`, `_`");
            self.advance_char();
            while let Some(byte) = self.peek() {
                if byte.is_ascii_alphanumeric() || byte == b'_' {
                    self.pos += 1;
                } else if byte >= 0x80 {
                    let next = self.source[self.pos..].chars().next().expect("in bounds");
                    if next.is_alphanumeric() {
                        self.advance_char();
                    } else {
                        break;
                    }
                } else {
                    break;
                }
            }
            self.push(TokenKind::Ident, start);
        } else {
            self.advance_char();
            self.error(
                E_INVALID_CHAR,
                format!("invalid character `{ch}`"),
                start,
                self.pos,
            );
            self.push(TokenKind::Unknown, start);
        }
    }

    // -- numbers ----------------------------------------------------------

    fn number(&mut self) {
        let start = self.pos;
        let mut base = 10u32;
        let mut prefixed = false;

        if self.bytes[self.pos] == b'0' {
            match self.peek_at(1) {
                Some(b'x' | b'X') => {
                    base = 16;
                    prefixed = true;
                    self.pos += 2;
                }
                Some(b'b' | b'B') => {
                    base = 2;
                    prefixed = true;
                    self.pos += 2;
                }
                Some(b'o' | b'O') => {
                    base = 8;
                    prefixed = true;
                    self.pos += 2;
                }
                _ => {}
            }
        }

        let (any, well_formed) = self.scan_digits(base);
        if !well_formed {
            self.error(
                E_MALFORMED_NUMBER,
                "malformed numeric literal",
                start,
                self.pos.max(start + 1),
            )
            .set_help("`_` may only appear between digits");
        }

        if !any {
            let bad_start = self.pos;
            let has_digit_like = matches!(self.peek(), Some(byte) if byte.is_ascii_alphanumeric());
            while matches!(self.peek(), Some(byte) if byte.is_ascii_alphanumeric() || byte == b'_')
            {
                self.pos += 1;
            }
            if has_digit_like {
                self.error(
                    E_INVALID_DIGIT,
                    format!("invalid digit in a base-{base} literal"),
                    bad_start,
                    self.pos,
                );
            } else {
                self.error(
                    E_MALFORMED_NUMBER,
                    "numeric literal has no digits",
                    start,
                    self.pos.max(start + 1),
                );
            }
            self.push(TokenKind::Int, start);
            return;
        }

        if prefixed {
            if matches!(self.peek(), Some(byte) if byte.is_ascii_alphanumeric() || byte == b'_') {
                let bad_start = self.pos;
                while matches!(self.peek(), Some(byte) if byte.is_ascii_alphanumeric() || byte == b'_')
                {
                    self.pos += 1;
                }
                self.error(
                    E_INVALID_DIGIT,
                    format!("invalid digit in a base-{base} literal"),
                    bad_start,
                    self.pos,
                );
            }
            self.push(TokenKind::Int, start);
            return;
        }

        let mut is_float = false;

        if self.peek() == Some(b'.') && self.peek_at(1).is_some_and(|byte| byte.is_ascii_digit()) {
            is_float = true;
            self.pos += 1;
            let (_, fraction_ok) = self.scan_digits(10);
            if !fraction_ok {
                self.error(
                    E_MALFORMED_NUMBER,
                    "malformed numeric literal",
                    start,
                    self.pos,
                )
                .set_help("`_` may only appear between digits");
            }
        }

        if matches!(self.peek(), Some(b'e' | b'E')) {
            let sign = usize::from(matches!(self.peek_at(1), Some(b'+' | b'-')));
            if self
                .peek_at(1 + sign)
                .is_some_and(|byte| byte.is_ascii_digit())
            {
                is_float = true;
                self.pos += 1 + sign;
                let (_, exponent_ok) = self.scan_digits(10);
                if !exponent_ok {
                    self.error(
                        E_MALFORMED_NUMBER,
                        "malformed numeric literal",
                        start,
                        self.pos,
                    )
                    .set_help("`_` may only appear between digits");
                }
            }
        }

        self.push(
            if is_float {
                TokenKind::Float
            } else {
                TokenKind::Int
            },
            start,
        );
    }

    /// Scan digits of `base`, allowing `_` only between digits. Returns
    /// `(any digit, underscores are well placed)`; leaves an invalid digit for
    /// the caller to report.
    fn scan_digits(&mut self, base: u32) -> (bool, bool) {
        let mut any = false;
        let mut well_formed = true;
        let mut previous_underscore = false;
        while let Some(byte) = self.peek() {
            if byte == b'_' {
                if !any || previous_underscore {
                    well_formed = false;
                }
                previous_underscore = true;
                self.pos += 1;
            } else if let Some(value) = literal::digit_value(byte) {
                if value >= base {
                    break;
                }
                any = true;
                previous_underscore = false;
                self.pos += 1;
            } else {
                break;
            }
        }
        if previous_underscore {
            well_formed = false;
        }
        (any, well_formed)
    }

    // -- strings and characters -------------------------------------------

    fn string(&mut self) {
        let start = self.pos;
        self.pos += 1;
        self.string_body(start, true);
        self.push(TokenKind::Str, start);
    }

    fn byte_string(&mut self) {
        let start = self.pos;
        self.pos += 2; // b"
        self.string_body(start, false);
        self.push(TokenKind::ByteStr, start);
    }

    /// Scan the body of a string, starting just after the opening quote.
    /// `open` is the offset of the opening quote (or `b`), used for error
    /// spans. Returns whether the string was closed.
    fn string_body(&mut self, open: usize, interpolate: bool) -> bool {
        loop {
            match self.peek() {
                None => {
                    self.error(
                        E_UNTERMINATED_STRING,
                        "unterminated string literal",
                        open,
                        self.pos,
                    )
                    .set_help("add a closing `\"`");
                    return false;
                }
                Some(b'"') => {
                    self.pos += 1;
                    return true;
                }
                Some(b'\n' | b'\r') => {
                    self.error(
                        E_UNTERMINATED_STRING,
                        "string literal is not closed on its line",
                        open,
                        self.pos,
                    )
                    .set_help("escape the newline as `\\n`, or close the string");
                    return false;
                }
                Some(b'\\') => self.escape(),
                Some(b'$') if interpolate && self.peek_at(1) == Some(b'{') => {
                    if !self.interpolation() {
                        return false;
                    }
                }
                Some(byte) if byte >= 0x80 => {
                    self.advance_char();
                }
                Some(_) => self.pos += 1,
            }
        }
    }

    /// `(byte string, number of hashes, prefix length)` when the current
    /// offset starts a raw string.
    fn raw_prefix(&self) -> Option<(bool, usize, usize)> {
        let mut at = self.pos;
        let byte_string = self.bytes.get(at) == Some(&b'b');
        if byte_string {
            at += 1;
        }
        if self.bytes.get(at) != Some(&b'r') {
            return None;
        }
        at += 1;
        let mut hashes = 0;
        while self.bytes.get(at) == Some(&b'#') {
            hashes += 1;
            at += 1;
        }
        if self.bytes.get(at) == Some(&b'"') {
            Some((byte_string, hashes, at + 1 - self.pos))
        } else {
            None
        }
    }

    fn raw_string(&mut self) {
        let start = self.pos;
        let (byte_string, hashes, prefix) = self.raw_prefix().expect("checked by caller");
        self.pos += prefix;
        loop {
            match self.peek() {
                None => {
                    self.error(
                        E_UNTERMINATED_RAW_STRING,
                        "unterminated raw string literal",
                        start,
                        self.pos,
                    )
                    .set_help("add the closing quote followed by the same number of `#`");
                    break;
                }
                Some(b'"') if self.hashes_follow(self.pos + 1, hashes) => {
                    self.pos += 1 + hashes;
                    break;
                }
                Some(byte) if byte >= 0x80 => {
                    self.advance_char();
                }
                Some(_) => self.pos += 1,
            }
        }
        self.push(
            if byte_string {
                TokenKind::ByteStr
            } else {
                TokenKind::RawStr
            },
            start,
        );
    }

    /// Scan a `${ ... }` section, starting at `$`. Nested braces, strings,
    /// characters and comments are tracked so the closing `}` is found.
    /// Returns whether the interpolation was closed.
    fn interpolation(&mut self) -> bool {
        let start = self.pos;
        self.pos += 2;
        let mut depth = 1usize;
        loop {
            match self.peek() {
                None => {
                    self.error(
                        E_UNCLOSED_INTERPOLATION,
                        "unclosed string interpolation",
                        start,
                        self.pos,
                    )
                    .set_help("add `}` to close `${`");
                    return false;
                }
                Some(b'{') => {
                    depth += 1;
                    self.pos += 1;
                }
                Some(b'}') => {
                    depth -= 1;
                    self.pos += 1;
                    if depth == 0 {
                        return true;
                    }
                }
                Some(b'"') => {
                    let open = self.pos;
                    self.pos += 1;
                    if !self.string_body(open, true) {
                        return false;
                    }
                }
                Some(b'\'') => self.skip_quoted_char(),
                Some(b'/') if self.peek_at(1) == Some(b'/') => {
                    while let Some(byte) = self.peek() {
                        if byte == b'\n' || byte == b'\r' {
                            break;
                        }
                        if byte >= 0x80 {
                            self.advance_char();
                        } else {
                            self.pos += 1;
                        }
                    }
                }
                Some(b'/') if self.peek_at(1) == Some(b'*') => {
                    if !self.skip_block_comment_body() {
                        self.error(
                            E_UNTERMINATED_COMMENT,
                            "unterminated block comment",
                            start,
                            self.pos,
                        );
                    }
                }
                Some(b'r' | b'b') if self.raw_prefix().is_some() => {
                    let raw_start = self.pos;
                    let (_, hashes, prefix) = self.raw_prefix().expect("checked");
                    self.pos += prefix;
                    let mut closed = false;
                    while !self.at_end() {
                        if self.peek() == Some(b'"') && self.hashes_follow(self.pos + 1, hashes) {
                            self.pos += 1 + hashes;
                            closed = true;
                            break;
                        }
                        if self.bytes[self.pos] >= 0x80 {
                            self.advance_char();
                        } else {
                            self.pos += 1;
                        }
                    }
                    if !closed {
                        self.error(
                            E_UNTERMINATED_RAW_STRING,
                            "unterminated raw string literal",
                            raw_start,
                            self.pos,
                        );
                        return false;
                    }
                }
                Some(byte) if byte >= 0x80 => {
                    self.advance_char();
                }
                Some(_) => self.pos += 1,
            }
        }
    }

    /// Skip a character literal inside an interpolation without emitting a
    /// token. The outer lexer will lex the expression later; this pass only
    /// needs to avoid mistaking its quotes and braces for structure.
    fn skip_quoted_char(&mut self) {
        self.pos += 1;
        while let Some(byte) = self.peek() {
            match byte {
                b'\\' => self.escape(),
                b'\'' => {
                    self.pos += 1;
                    return;
                }
                b'\n' | b'\r' => return,
                byte if byte >= 0x80 => {
                    self.advance_char();
                }
                _ => self.pos += 1,
            }
        }
    }

    /// The length of `'name` when it is a label rather than a character
    /// literal: an identifier that is not followed by a closing quote.
    fn label_prefix(&self) -> Option<usize> {
        let mut at = self.pos + 1;
        let first = *self.bytes.get(at)?;
        if !(first.is_ascii_alphabetic() || first == b'_') {
            return None;
        }
        while let Some(byte) = self.bytes.get(at) {
            if byte.is_ascii_alphanumeric() || *byte == b'_' {
                at += 1;
            } else {
                break;
            }
        }
        if self.bytes.get(at) == Some(&b'\'') {
            None
        } else {
            Some(at - self.pos)
        }
    }

    fn label(&mut self) {
        let start = self.pos;
        let length = self.label_prefix().expect("checked by caller");
        self.pos += length;
        self.push(TokenKind::Label, start);
    }

    fn char_literal(&mut self) {
        let start = self.pos;
        self.pos += 1;

        match self.peek() {
            None => {
                self.error(
                    E_UNTERMINATED_CHAR,
                    "unterminated character literal",
                    start,
                    self.pos,
                );
                self.push(TokenKind::Char, start);
                return;
            }
            Some(b'\'') => {
                self.pos += 1;
                self.error(E_CHAR_ARITY, "empty character literal", start, self.pos)
                    .set_help("a character literal contains exactly one character");
                self.push(TokenKind::Char, start);
                return;
            }
            Some(b'\n' | b'\r') => {
                self.error(
                    E_UNTERMINATED_CHAR,
                    "character literal is not closed on its line",
                    start,
                    self.pos,
                );
                self.push(TokenKind::Char, start);
                return;
            }
            Some(_) => {}
        }

        if self.peek() == Some(b'\\') {
            self.escape();
        } else {
            self.advance_char();
        }

        match self.peek() {
            Some(b'\'') => self.pos += 1,
            None | Some(b'\n' | b'\r') => {
                self.error(
                    E_UNTERMINATED_CHAR,
                    "unterminated character literal",
                    start,
                    self.pos,
                )
                .set_help("add a closing `'`");
            }
            Some(_) => {
                self.error(
                    E_CHAR_ARITY,
                    "character literal contains more than one character",
                    start,
                    self.pos,
                )
                .set_help("a character literal contains exactly one character");
                while let Some(byte) = self.peek() {
                    match byte {
                        b'\'' => {
                            self.pos += 1;
                            break;
                        }
                        b'\n' | b'\r' => break,
                        b'\\' => self.escape(),
                        byte if byte >= 0x80 => {
                            self.advance_char();
                        }
                        _ => self.pos += 1,
                    }
                }
            }
        }

        self.push(TokenKind::Char, start);
    }

    /// Validate and consume one escape sequence. `self.pos` is at the
    /// backslash. Invalid escapes are reported but still consumed, so the
    /// literal stays one token.
    fn escape(&mut self) {
        let start = self.pos;
        self.pos += 1;
        match self.peek() {
            None => {
                self.error(
                    E_INVALID_ESCAPE,
                    "incomplete escape sequence",
                    start,
                    self.pos,
                );
            }
            Some(byte) if literal::simple_escape(byte).is_some() => {
                self.pos += 1;
            }
            Some(b'u') => {
                self.pos += 1;
                self.unicode_escape(start);
            }
            Some(b'\n' | b'\r') => {
                self.error(
                    E_INVALID_ESCAPE,
                    "a line break cannot follow `\\`",
                    start,
                    self.pos,
                );
            }
            Some(byte) if byte >= 0x80 => {
                let ch = self.advance_char();
                self.error(
                    E_INVALID_ESCAPE,
                    format!("unknown escape `\\{ch}`"),
                    start,
                    self.pos,
                )
                .set_help("valid escapes are `\\n \\r \\t \\0 \\\\ \\' \\\" \\$ \\u{...}`");
            }
            Some(byte) => {
                self.pos += 1;
                self.error(
                    E_INVALID_ESCAPE,
                    format!("unknown escape `\\{}`", byte as char),
                    start,
                    self.pos,
                )
                .set_help("valid escapes are `\\n \\r \\t \\0 \\\\ \\' \\\" \\$ \\u{...}`");
            }
        }
    }

    fn unicode_escape(&mut self, escape_start: usize) {
        if self.peek() != Some(b'{') {
            self.error(
                E_INVALID_UNICODE_ESCAPE,
                "a Unicode escape is written `\\u{...}`",
                escape_start,
                self.pos,
            );
            return;
        }
        self.pos += 1;
        let digits_start = self.pos;
        while self.peek().is_some_and(|byte| byte.is_ascii_hexdigit()) {
            self.pos += 1;
        }
        let digits = &self.source[digits_start..self.pos];
        let closed = self.peek() == Some(b'}');
        if !closed {
            while let Some(byte) = self.peek() {
                if byte == b'}' || byte == b'\n' || byte == b'\r' {
                    break;
                }
                if byte >= 0x80 {
                    self.advance_char();
                } else {
                    self.pos += 1;
                }
            }
            if self.peek() == Some(b'}') {
                self.pos += 1;
            }
        }
        let bad = digits.is_empty()
            || digits.len() > 6
            || !closed
            || u32::from_str_radix(digits, 16)
                .ok()
                .and_then(char::from_u32)
                .is_none();
        if bad {
            self.error(
                E_INVALID_UNICODE_ESCAPE,
                "invalid Unicode escape",
                escape_start,
                self.pos,
            )
            .set_help("write one to six hex digits inside `\\u{...}`, for a valid scalar value");
        } else {
            self.pos += 1; // `}`
        }
    }

    // -- punctuation ------------------------------------------------------

    fn punctuation(&mut self) {
        let start = self.pos;
        let byte = self.bytes[self.pos];
        let next = self.peek_at(1);
        let next2 = self.peek_at(2);

        let kind = match byte {
            b'(' => self.one(TokenKind::LParen),
            b')' => self.one(TokenKind::RParen),
            b'{' => self.one(TokenKind::LBrace),
            b'}' => self.one(TokenKind::RBrace),
            b'[' => self.one(TokenKind::LBracket),
            b']' => self.one(TokenKind::RBracket),
            b',' => self.one(TokenKind::Comma),
            b';' => self.one(TokenKind::Semi),
            b'~' => self.one(TokenKind::Tilde),
            b'?' => self.one(TokenKind::Question),
            b'@' => self.one(TokenKind::At),
            b'#' => self.one(TokenKind::Hash),
            b'$' => self.one(TokenKind::Dollar),
            b'\\' => self.one(TokenKind::Backslash),
            b':' => {
                if next == Some(b':') {
                    self.pos += 2;
                    TokenKind::ColonColon
                } else {
                    self.one(TokenKind::Colon)
                }
            }
            b'.' => match (next, next2) {
                (Some(b'.'), Some(b'=')) => {
                    self.pos += 3;
                    TokenKind::DotDotEq
                }
                (Some(b'.'), _) => {
                    self.pos += 2;
                    TokenKind::DotDot
                }
                _ => self.one(TokenKind::Dot),
            },
            b'=' => match next {
                Some(b'>') => {
                    self.pos += 2;
                    TokenKind::FatArrow
                }
                Some(b'=') => {
                    self.pos += 2;
                    TokenKind::EqEq
                }
                _ => self.one(TokenKind::Eq),
            },
            b'-' => match next {
                Some(b'>') => {
                    self.pos += 2;
                    TokenKind::Arrow
                }
                Some(b'=') => {
                    self.pos += 2;
                    TokenKind::MinusEq
                }
                _ => self.one(TokenKind::Minus),
            },
            b'<' => match next {
                Some(b'<') => {
                    if next2 == Some(b'=') {
                        self.pos += 3;
                        TokenKind::ShlEq
                    } else {
                        self.pos += 2;
                        TokenKind::Shl
                    }
                }
                Some(b'=') => {
                    self.pos += 2;
                    TokenKind::LtEq
                }
                _ => self.one(TokenKind::Lt),
            },
            b'>' => match next {
                Some(b'>') => {
                    if next2 == Some(b'=') {
                        self.pos += 3;
                        TokenKind::ShrEq
                    } else {
                        self.pos += 2;
                        TokenKind::Shr
                    }
                }
                Some(b'=') => {
                    self.pos += 2;
                    TokenKind::GtEq
                }
                _ => self.one(TokenKind::Gt),
            },
            b'&' => match next {
                Some(b'&') => {
                    self.pos += 2;
                    TokenKind::AmpAmp
                }
                Some(b'=') => {
                    self.pos += 2;
                    TokenKind::AmpEq
                }
                _ => self.one(TokenKind::Amp),
            },
            b'|' => match next {
                Some(b'|') => {
                    self.pos += 2;
                    TokenKind::PipePipe
                }
                Some(b'=') => {
                    self.pos += 2;
                    TokenKind::PipeEq
                }
                _ => self.one(TokenKind::Pipe),
            },
            b'+' => self.compound(TokenKind::Plus, TokenKind::PlusEq),
            b'*' => self.compound(TokenKind::Star, TokenKind::StarEq),
            b'/' => self.compound(TokenKind::Slash, TokenKind::SlashEq),
            b'%' => self.compound(TokenKind::Percent, TokenKind::PercentEq),
            b'^' => self.compound(TokenKind::Caret, TokenKind::CaretEq),
            b'!' => {
                if next == Some(b'=') {
                    self.pos += 2;
                    TokenKind::BangEq
                } else {
                    self.one(TokenKind::Bang)
                }
            }
            _ => {
                let ch = self.advance_char();
                self.error(
                    E_INVALID_CHAR,
                    format!("invalid character `{ch}`"),
                    start,
                    self.pos,
                );
                TokenKind::Unknown
            }
        };

        self.push(kind, start);
    }

    fn one(&mut self, kind: TokenKind) -> TokenKind {
        self.pos += 1;
        kind
    }

    fn compound(&mut self, plain: TokenKind, assigned: TokenKind) -> TokenKind {
        if self.peek_at(1) == Some(b'=') {
            self.pos += 2;
            assigned
        } else {
            self.pos += 1;
            plain
        }
    }
}
