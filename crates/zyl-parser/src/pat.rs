//! Pattern syntax: literals, ranges, paths, tuples, structs, bindings,
//! `|` alternatives and `p @ pat` bindings.

use zyl_lexer::{Keyword, TokenKind};

use crate::node::NodeKind;
use crate::parser::Parser;

impl<'a> Parser<'a> {
    /// A full pattern, including `|` alternatives at the top level.
    pub fn parse_pattern(&mut self) {
        if !self.enter() {
            self.builder.start_node(NodeKind::Pattern);
            self.builder.finish_node();
            self.leave();
            return;
        }
        let cp = self.checkpoint();
        self.parse_single_pattern();
        if self.at(TokenKind::Pipe) {
            self.builder.start_node_at(NodeKind::OrPattern, cp);
            while self.eat(TokenKind::Pipe) {
                self.parse_single_pattern();
            }
            self.builder.finish_node();
        }
        self.leave();
    }

    pub fn parse_single_pattern(&mut self) {
        match self.peek_kind() {
            TokenKind::Ident => {
                let text = self.peek_text().to_string();
                if text == "_" && !self.path_pattern_ahead() {
                    self.builder.start_node(NodeKind::WildcardPattern);
                    self.bump();
                    self.builder.finish_node();
                    return;
                }
                if self.path_pattern_ahead() {
                    self.parse_path_pattern();
                    return;
                }
                // A plain binding, optionally `name @ pattern`.
                self.builder.start_node(NodeKind::BindingPattern);
                self.bump();
                if self.eat(TokenKind::At) {
                    self.parse_single_pattern();
                }
                self.builder.finish_node();
            }
            TokenKind::Keyword(Keyword::SelfValue | Keyword::SelfType | Keyword::Crate) => {
                self.parse_path_pattern();
            }
            TokenKind::Int
            | TokenKind::Float
            | TokenKind::Char
            | TokenKind::Str
            | TokenKind::RawStr
            | TokenKind::ByteStr
            | TokenKind::Keyword(Keyword::True | Keyword::False) => {
                let cp = self.checkpoint();
                self.builder.start_node(NodeKind::LiteralPattern);
                self.bump();
                self.builder.finish_node();
                self.maybe_range_tail(cp);
            }
            TokenKind::Minus => {
                // Negative numeric literal pattern: `-1`, not a range start
                // that needs wrapping beyond the literal itself.
                self.builder.start_node(NodeKind::LiteralPattern);
                self.bump();
                if matches!(self.peek_kind(), TokenKind::Int | TokenKind::Float) {
                    self.bump();
                } else {
                    self.error_here("expected a numeric literal after `-`");
                }
                self.builder.finish_node();
            }
            TokenKind::LParen => {
                self.builder.start_node(NodeKind::TuplePattern);
                self.bump();
                loop {
                    if self.at(TokenKind::RParen) || self.at_eof() {
                        break;
                    }
                    self.parse_pattern();
                    if !self.eat(TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(TokenKind::RParen, "`)`");
                self.builder.finish_node();
            }
            TokenKind::LBracket => {
                self.builder.start_node(NodeKind::TuplePattern);
                self.bump();
                loop {
                    if self.at(TokenKind::RBracket) || self.at_eof() {
                        break;
                    }
                    self.parse_pattern();
                    if !self.eat(TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(TokenKind::RBracket, "`]`");
                self.builder.finish_node();
            }
            TokenKind::Amp => {
                self.builder.start_node(NodeKind::Pattern);
                self.bump();
                self.eat_kw(Keyword::Mut);
                self.parse_single_pattern();
                self.builder.finish_node();
            }
            _ => {
                self.error_here(&format!(
                    "expected a pattern, found {}",
                    self.describe_peek()
                ));
                self.builder.start_node(NodeKind::Pattern);
                // Consume the offending token unless it is structural, so
                // callers make progress without eating their delimiters.
                if !matches!(
                    self.peek_kind(),
                    TokenKind::RBrace
                        | TokenKind::RParen
                        | TokenKind::RBracket
                        | TokenKind::Comma
                        | TokenKind::FatArrow
                        | TokenKind::Eof
                ) {
                    self.bump();
                }
                self.builder.finish_node();
            }
        }
    }

    /// After a literal pattern, `..` / `..=` turns it into a range. The end
    /// may be omitted (`1..`).
    fn maybe_range_tail(&mut self, cp: crate::builder::Checkpoint) {
        if self.at(TokenKind::DotDot) || self.at(TokenKind::DotDotEq) {
            self.builder.start_node_at(NodeKind::RangePattern, cp);
            self.bump();
            if self.can_start_pattern() {
                self.parse_single_pattern();
            }
            self.builder.finish_node();
        }
    }

    fn can_start_pattern(&self) -> bool {
        matches!(
            self.peek_kind(),
            TokenKind::Ident
                | TokenKind::Int
                | TokenKind::Float
                | TokenKind::Char
                | TokenKind::Str
                | TokenKind::RawStr
                | TokenKind::ByteStr
                | TokenKind::LParen
                | TokenKind::LBracket
                | TokenKind::Minus
                | TokenKind::Amp
                | TokenKind::Keyword(
                    Keyword::True
                        | Keyword::False
                        | Keyword::SelfValue
                        | Keyword::SelfType
                        | Keyword::Crate
                )
        )
    }

    /// Whether the identifier at the cursor begins a path pattern (a variant
    /// or struct name) rather than a binding: it is followed by `::`, `(`
    /// or `{`, or it starts with an uppercase letter.
    fn path_pattern_ahead(&self) -> bool {
        let first = self.peek_text();
        if first.starts_with(|c: char| c.is_ascii_uppercase()) {
            return true;
        }
        matches!(
            self.peek2_kind(),
            TokenKind::ColonColon | TokenKind::LParen | TokenKind::LBrace
        )
    }

    /// `Shape::Circle(r)`, `Rect { w, h: p, .. }`, `None`.
    fn parse_path_pattern(&mut self) {
        let cp = self.checkpoint();
        self.parse_path();
        if self.at(TokenKind::LParen) {
            self.builder.start_node_at(NodeKind::Pattern, cp);
            self.bump();
            loop {
                if self.at(TokenKind::RParen) || self.at_eof() {
                    break;
                }
                self.parse_pattern();
                if !self.eat(TokenKind::Comma) {
                    break;
                }
            }
            self.expect(TokenKind::RParen, "`)`");
            self.builder.finish_node();
        } else if self.at(TokenKind::LBrace) {
            self.builder.start_node_at(NodeKind::Pattern, cp);
            self.bump();
            loop {
                if self.at(TokenKind::RBrace) || self.at_eof() {
                    break;
                }
                if self.eat(TokenKind::DotDot) {
                    // `..` rest-pattern: remaining fields are ignored.
                    if !self.at(TokenKind::RBrace) {
                        self.parse_pattern();
                    }
                } else if self.at_ident() {
                    // `w`, `w: pattern`.
                    self.builder.start_node(NodeKind::FieldInit);
                    self.bump();
                    if self.eat(TokenKind::Colon) {
                        self.parse_pattern();
                    }
                    self.builder.finish_node();
                } else {
                    self.error_here(&format!(
                        "expected a field name, found {}",
                        self.describe_peek()
                    ));
                    self.bump();
                }
                if !self.eat(TokenKind::Comma) {
                    break;
                }
            }
            self.expect(TokenKind::RBrace, "`}`");
            self.builder.finish_node();
        }
        // A path with `::` but no payload stays a bare PathExpr; that is the
        // shape consumers should expect for `Shape::Empty`.
    }
}
