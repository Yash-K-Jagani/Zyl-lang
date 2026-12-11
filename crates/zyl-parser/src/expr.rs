//! Expression syntax, parsed with a Pratt (precedence-climbing) loop.
//!
//! Type arguments never appear in expression position, so `<` is always a
//! comparison here and `Vec<int>` can only be read in [`Parser::parse_ty`].
//! Struct literals are the one ambiguity: `if x == Rect { .. }` would eat
//! the `if` block. Callers that know a block follows pass
//! `allow_struct_literal = false` for the condition/scrutinee.

use zyl_lexer::{Keyword, TokenKind};

use crate::node::NodeKind;
use crate::parser::Parser;
use crate::prec;

impl<'a> Parser<'a> {
    /// Parse an expression whose operators all bind at least `min_bp`.
    pub fn parse_expr(&mut self) {
        self.parse_expr_bp(0, true);
    }

    pub fn parse_expr_bp(&mut self, min_bp: u8, allow_struct_literal: bool) {
        if !self.enter() {
            self.builder.start_node(NodeKind::Error);
            self.builder.finish_node();
            self.leave();
            return;
        }
        let cp = self.checkpoint();
        self.parse_prefix(allow_struct_literal);
        loop {
            // Postfix: calls, fields, indexing and `?` bind tightest.
            if self.try_postfix(cp) {
                continue;
            }
            let kind = self.peek_kind();
            let Some((left_bp, right_bp)) = prec::infix_binding(kind) else {
                break;
            };
            if left_bp < min_bp {
                break;
            }
            if kind == TokenKind::Keyword(Keyword::As) {
                self.builder.start_node_at(NodeKind::Binary, cp);
                self.bump();
                self.parse_ty();
                self.builder.finish_node();
                continue;
            }
            let range = matches!(kind, TokenKind::DotDot | TokenKind::DotDotEq);
            self.builder.start_node_at(
                if range {
                    NodeKind::Range
                } else {
                    NodeKind::Binary
                },
                cp,
            );
            self.bump();
            // A range end may be omitted (`1..`, `..=9` is handled by the
            // prefix parser); only parse one when something can start it.
            if !(range && !self.can_start_expr()) {
                self.parse_expr_bp(right_bp, allow_struct_literal);
            }
            self.builder.finish_node();
            // `cp` still points at the same child slot: the wrapped node
            // replaced the left-hand side in the enclosing node.
        }
        self.leave();
    }

    pub fn can_start_expr(&self) -> bool {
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
                | TokenKind::LBrace
                | TokenKind::Minus
                | TokenKind::Bang
                | TokenKind::Star
                | TokenKind::Amp
                | TokenKind::Tilde
                | TokenKind::Pipe
                | TokenKind::PipePipe
                | TokenKind::DotDot
                | TokenKind::DotDotEq
                | TokenKind::Keyword(
                    Keyword::True
                        | Keyword::False
                        | Keyword::If
                        | Keyword::Match
                        | Keyword::Loop
                        | Keyword::While
                        | Keyword::For
                        | Keyword::Return
                        | Keyword::Break
                        | Keyword::Continue
                        | Keyword::Unsafe
                        | Keyword::Arena
                        | Keyword::Unchecked
                        | Keyword::Let
                        | Keyword::Crate
                        | Keyword::SelfValue
                        | Keyword::SelfType
                )
        )
    }

    /// One postfix step at the cursor, wrapping the expression parsed since
    /// `cp`. Returns whether anything was consumed.
    fn try_postfix(&mut self, cp: crate::builder::Checkpoint) -> bool {
        match self.peek_kind() {
            TokenKind::LParen => {
                self.builder.start_node_at(NodeKind::Call, cp);
                self.bump();
                loop {
                    if self.at(TokenKind::RParen) || self.at_eof() {
                        break;
                    }
                    self.parse_expr_bp(0, true);
                    if !self.eat(TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(TokenKind::RParen, "`)`");
                self.builder.finish_node();
                true
            }
            TokenKind::LBracket => {
                self.builder.start_node_at(NodeKind::Index, cp);
                self.bump();
                self.parse_expr_bp(0, true);
                self.expect(TokenKind::RBracket, "`]`");
                self.builder.finish_node();
                true
            }
            TokenKind::Dot => {
                if self.peek2_kind() == TokenKind::Int {
                    // `1.foo` was lexed as `1` `.` `foo`; a tuple index like
                    // `t.0` is the same shape in reverse. Both are fields.
                }
                self.builder.start_node_at(NodeKind::FieldExpr, cp);
                self.bump();
                if self.at_ident()
                    || matches!(self.peek_kind(), TokenKind::Int)
                    || self.at_kw(Keyword::SelfValue)
                {
                    self.bump();
                } else {
                    self.error_here(&format!(
                        "expected a field name after `.`, found {}",
                        self.describe_peek()
                    ));
                }
                // Method turbofish: `x.parse::<int>()`.
                if self.at(TokenKind::ColonColon) && self.peek_nth(1).kind == TokenKind::Lt {
                    self.bump();
                    self.parse_generic_args();
                }
                self.builder.finish_node();
                true
            }
            TokenKind::Question => {
                self.builder.start_node_at(NodeKind::Unary, cp);
                self.bump();
                self.builder.finish_node();
                true
            }
            _ => false,
        }
    }

    fn parse_prefix(&mut self, allow_struct_literal: bool) {
        // Labels: `'outer: loop { ... }`, `'a: { ... }`.
        if self.at(TokenKind::Label) && self.peek2_kind() == TokenKind::Colon {
            match self.peek3_kind() {
                TokenKind::Keyword(Keyword::Loop) => {
                    self.builder.start_node(NodeKind::Loop);
                    self.bump();
                    self.bump();
                    self.bump();
                    self.parse_block_into_current();
                    self.builder.finish_node();
                    return;
                }
                TokenKind::Keyword(Keyword::While) => {
                    self.builder.start_node(NodeKind::While);
                    self.bump();
                    self.bump();
                    self.bump();
                    self.parse_expr_bp(0, false);
                    self.parse_block();
                    self.builder.finish_node();
                    return;
                }
                TokenKind::Keyword(Keyword::For) => {
                    self.builder.start_node(NodeKind::For);
                    self.bump();
                    self.bump();
                    self.bump();
                    self.parse_pattern();
                    self.expect_kw(Keyword::In);
                    self.parse_expr_bp(0, false);
                    self.parse_block();
                    self.builder.finish_node();
                    return;
                }
                TokenKind::LBrace => {
                    self.builder.start_node(NodeKind::Block);
                    self.bump();
                    self.bump();
                    self.parse_block_body();
                    self.builder.finish_node();
                    return;
                }
                _ => {}
            }
        }

        match self.peek_kind() {
            // Unary operators.
            TokenKind::Minus | TokenKind::Bang | TokenKind::Star | TokenKind::Tilde => {
                self.builder.start_node(NodeKind::Unary);
                self.bump();
                self.parse_expr_bp(prec::UNARY_BP, allow_struct_literal);
                self.builder.finish_node();
            }
            TokenKind::Amp => {
                self.builder.start_node(NodeKind::Unary);
                self.bump();
                self.eat_kw(Keyword::Mut);
                self.parse_expr_bp(prec::UNARY_BP, allow_struct_literal);
                self.builder.finish_node();
            }
            TokenKind::DotDot | TokenKind::DotDotEq
                if matches!(
                    self.peek2_kind(),
                    TokenKind::Int | TokenKind::Ident | TokenKind::Float
                ) || self.peek2_kind() == TokenKind::Keyword(Keyword::SelfValue) =>
            {
                // Leading-omitted range end is not part of the design
                // grammar except as a pattern; in expression position `..x`
                // is read as a range with no start.
                self.builder.start_node(NodeKind::Range);
                self.bump();
                self.parse_expr_bp(6, allow_struct_literal);
                self.builder.finish_node();
            }
            TokenKind::Int
            | TokenKind::Float
            | TokenKind::Char
            | TokenKind::Str
            | TokenKind::RawStr
            | TokenKind::ByteStr
            | TokenKind::Keyword(Keyword::True | Keyword::False) => {
                self.builder.start_node(NodeKind::Literal);
                self.bump();
                self.builder.finish_node();
            }
            TokenKind::LParen => self.parse_paren_expr(),
            TokenKind::LBracket => self.parse_array_expr(),
            TokenKind::LBrace => self.parse_block(),
            TokenKind::Pipe | TokenKind::PipePipe => self.parse_closure(),
            TokenKind::Keyword(Keyword::If) => self.parse_if(),
            TokenKind::Keyword(Keyword::Match) => self.parse_match(),
            TokenKind::Keyword(Keyword::Loop) => {
                self.builder.start_node(NodeKind::Loop);
                self.bump();
                self.parse_block();
                self.builder.finish_node();
            }
            TokenKind::Keyword(Keyword::While) => {
                self.builder.start_node(NodeKind::While);
                self.bump();
                if self.at_kw(Keyword::Let) {
                    self.parse_let_pattern_head();
                }
                self.parse_expr_bp(0, false);
                self.parse_block();
                self.builder.finish_node();
            }
            TokenKind::Keyword(Keyword::For) => {
                self.builder.start_node(NodeKind::For);
                self.bump();
                self.parse_pattern();
                self.expect_kw(Keyword::In);
                self.parse_expr_bp(0, false);
                self.parse_block();
                self.builder.finish_node();
            }
            TokenKind::Keyword(Keyword::Return) => {
                self.builder.start_node(NodeKind::Return);
                self.bump();
                if self.can_start_expr() && !self.at(TokenKind::LBrace) {
                    self.parse_expr_bp(0, allow_struct_literal);
                }
                self.builder.finish_node();
            }
            TokenKind::Keyword(Keyword::Break) => {
                self.builder.start_node(NodeKind::Break);
                self.bump();
                if self.at(TokenKind::Label) {
                    self.bump();
                }
                if self.can_start_expr() && !self.at(TokenKind::LBrace) {
                    self.parse_expr_bp(0, allow_struct_literal);
                }
                self.builder.finish_node();
            }
            TokenKind::Keyword(Keyword::Continue) => {
                self.builder.start_node(NodeKind::Continue);
                self.bump();
                if self.at(TokenKind::Label) {
                    self.bump();
                }
                self.builder.finish_node();
            }
            TokenKind::Keyword(Keyword::Unsafe) => {
                self.builder.start_node(NodeKind::UnsafeBlock);
                self.bump();
                self.parse_block();
                self.builder.finish_node();
            }
            TokenKind::Keyword(Keyword::Arena) => {
                self.builder.start_node(NodeKind::ArenaBlock);
                self.bump();
                if self.at_ident() {
                    self.bump();
                } else {
                    self.error_here("expected an arena name");
                }
                self.parse_block();
                self.builder.finish_node();
            }
            TokenKind::Keyword(Keyword::Unchecked) => {
                self.builder.start_node(NodeKind::UncheckedBlock);
                self.bump();
                self.parse_block();
                self.builder.finish_node();
            }
            TokenKind::Ident
            | TokenKind::Keyword(Keyword::Crate | Keyword::SelfValue | Keyword::SelfType) => {
                self.parse_path_expr(allow_struct_literal);
            }
            _ => {
                self.error_here(&format!(
                    "expected an expression, found {}",
                    self.describe_peek()
                ));
                self.builder.start_node(NodeKind::Error);
                if !matches!(
                    self.peek_kind(),
                    TokenKind::RBrace
                        | TokenKind::RParen
                        | TokenKind::RBracket
                        | TokenKind::Comma
                        | TokenKind::Semi
                        | TokenKind::FatArrow
                        | TokenKind::Eof
                ) {
                    self.bump();
                }
                self.builder.finish_node();
            }
        }
    }

    pub fn expect_kw(&mut self, keyword: Keyword) -> bool {
        if self.eat_kw(keyword) {
            return true;
        }
        self.error_here(&format!("expected `{keyword}`"));
        false
    }

    /// `let` inside `if let` / `while let`: the pattern, `=`, then the
    /// scrutinee is parsed by the caller as the following expression.
    fn parse_let_pattern_head(&mut self) {
        self.bump(); // let
        self.parse_pattern();
        self.expect(TokenKind::Eq, "`=`");
    }

    fn parse_paren_expr(&mut self) {
        // `()` is the unit literal; `(x)` grouping; `(a, b)` a tuple.
        if self.peek2_kind() == TokenKind::RParen {
            self.builder.start_node(NodeKind::Literal);
            self.bump();
            self.bump();
            self.builder.finish_node();
            return;
        }
        let cp = self.checkpoint();
        self.bump(); // (
        self.parse_expr_bp(0, true);
        if self.eat(TokenKind::Comma) {
            self.builder.start_node_at(NodeKind::Tuple, cp);
            // The `(` token went to the enclosing node before the checkpoint
            // split point only when the checkpoint was taken first; here the
            // checkpoint predates it, so it moved into the Tuple node.
            loop {
                if self.at(TokenKind::RParen) || self.at_eof() {
                    break;
                }
                self.parse_expr_bp(0, true);
                if !self.eat(TokenKind::Comma) {
                    break;
                }
            }
            self.expect(TokenKind::RParen, "`)`");
            self.builder.finish_node();
        } else {
            self.builder.start_node_at(NodeKind::Paren, cp);
            self.expect(TokenKind::RParen, "`)`");
            self.builder.finish_node();
        }
    }

    fn parse_array_expr(&mut self) {
        self.builder.start_node(NodeKind::Array);
        self.bump();
        loop {
            if self.at(TokenKind::RBracket) || self.at_eof() {
                break;
            }
            self.parse_expr_bp(0, true);
            if self.eat(TokenKind::Semi) {
                // `[value; count]` repeat form.
                self.parse_expr_bp(0, true);
                break;
            }
            if !self.eat(TokenKind::Comma) {
                break;
            }
        }
        self.expect(TokenKind::RBracket, "`]`");
        self.builder.finish_node();
    }

    fn parse_closure(&mut self) {
        self.builder.start_node(NodeKind::Closure);
        if self.at(TokenKind::PipePipe) {
            // `|| body`: the fused token is the empty parameter list.
            self.bump();
        } else {
            self.bump(); // |
            self.builder.start_node(NodeKind::ParamList);
            loop {
                if self.at(TokenKind::Pipe) || self.at(TokenKind::PipePipe) || self.at_eof() {
                    break;
                }
                self.builder.start_node(NodeKind::Param);
                // A single pattern only: a top-level `|` here is the
                // closure's closing bar, not an or-pattern separator.
                self.parse_single_pattern();
                if self.eat(TokenKind::Colon) {
                    self.parse_ty();
                }
                self.builder.finish_node();
                if !self.eat(TokenKind::Comma) {
                    break;
                }
            }
            self.builder.finish_node();
            // Closing bar. A fused `||` here is the close plus a nested
            // closure's open in `|x|| ...`; consuming it whole loses the
            // nested open, an accepted edge (write `|x| |y| ...` spaced).
            if !self.eat(TokenKind::Pipe) && !self.eat(TokenKind::PipePipe) {
                self.error_here("expected `|` to close the closure parameters");
            }
        }
        if self.at(TokenKind::LBrace) {
            self.parse_block();
        } else {
            self.parse_expr_bp(0, true);
        }
        self.builder.finish_node();
    }

    pub fn parse_if(&mut self) {
        self.builder.start_node(NodeKind::If);
        self.bump(); // if
        if self.at_kw(Keyword::Let) {
            self.parse_let_pattern_head();
        }
        self.parse_expr_bp(0, false);
        self.parse_block();
        if self.eat_kw(Keyword::Else) {
            if self.at_kw(Keyword::If) {
                self.parse_if();
            } else {
                self.parse_block();
            }
        }
        self.builder.finish_node();
    }

    pub fn parse_match(&mut self) {
        self.builder.start_node(NodeKind::Match);
        self.bump(); // match
        self.parse_expr_bp(0, false);
        if self.eat(TokenKind::LBrace) {
            loop {
                self.bump_trivia();
                if self.at(TokenKind::RBrace) || self.at_eof() {
                    break;
                }
                let before = self.pos;
                self.builder.start_node(NodeKind::MatchArm);
                self.parse_pattern();
                if self.eat_kw(Keyword::If) {
                    self.parse_expr_bp(0, false);
                }
                if !self.eat(TokenKind::FatArrow) {
                    self.error_here(&format!("expected `=>`, found {}", self.describe_peek()));
                } else {
                    self.parse_expr_bp(0, true);
                }
                let _ = self.eat(TokenKind::Comma);
                self.builder.finish_node();
                if self.pos == before {
                    self.skip_one_into_error();
                }
            }
            self.expect(TokenKind::RBrace, "`}`");
        } else {
            self.error_here(&format!(
                "expected `{{` after the match scrutinee, found {}",
                self.describe_peek()
            ));
        }
        self.builder.finish_node();
    }

    /// A path primary, possibly a struct literal: `Rect { w: 1, h: 2 }`,
    /// `Rect { ..base }`.
    fn parse_path_expr(&mut self, allow_struct_literal: bool) {
        let cp = self.checkpoint();
        self.parse_path();
        if allow_struct_literal && self.at(TokenKind::LBrace) && self.struct_literal_ahead() {
            self.builder.start_node_at(NodeKind::StructLiteral, cp);
            self.bump(); // {
            loop {
                if self.at(TokenKind::RBrace) || self.at_eof() {
                    break;
                }
                if self.eat(TokenKind::DotDot) {
                    self.parse_expr_bp(0, true);
                } else if self.at_ident() {
                    self.builder.start_node(NodeKind::FieldInit);
                    self.bump();
                    if self.eat(TokenKind::Colon) {
                        self.parse_expr_bp(0, true);
                    }
                    self.builder.finish_node();
                } else {
                    self.error_here(&format!(
                        "expected a field name or `..`, found {}",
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
    }

    /// After a path, `{` opens a struct literal only when what follows looks
    /// like fields (`name`, `name:`, `..`, or `}`).
    fn struct_literal_ahead(&self) -> bool {
        // Cursor is at `{`: the next significant token decides.
        match self.peek_nth(1).kind {
            TokenKind::RBrace | TokenKind::DotDot => true,
            TokenKind::Ident => matches!(
                self.peek_nth(2).kind,
                TokenKind::Colon | TokenKind::Comma | TokenKind::RBrace
            ),
            _ => false,
        }
    }
}
