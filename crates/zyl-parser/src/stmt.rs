//! Blocks and statements.
//!
//! A block is an expression: its last statement, when it carries no `;`, is
//! its value. The parser records that shape faithfully — an `ExprStmt`
//! without a semicolon token — and leaves the meaning to semantics.

use zyl_lexer::{Keyword, TokenKind};

use crate::node::NodeKind;
use crate::parser::Parser;

impl<'a> Parser<'a> {
    /// `{ stmts }` as a `Block` node.
    pub fn parse_block(&mut self) {
        self.builder.start_node(NodeKind::Block);
        self.parse_block_body();
        self.builder.finish_node();
    }

    /// The inside of a block whose `Block` node is already open (also used
    /// for labelled blocks).
    pub fn parse_block_into_current(&mut self) {
        self.parse_block_body();
    }

    pub fn parse_block_body(&mut self) {
        if !self.eat(TokenKind::LBrace) {
            self.error_here(&format!("expected `{{`, found {}", self.describe_peek()));
            return;
        }
        loop {
            self.bump_trivia();
            if self.at(TokenKind::RBrace) || self.at_eof() {
                break;
            }
            let before = self.pos;
            self.parse_stmt();
            if self.pos == before && !self.at(TokenKind::RBrace) && !self.at_eof() {
                // Defensive progress: never spin on one token.
                self.skip_one_into_error();
            }
        }
        self.expect(TokenKind::RBrace, "`}`");
    }

    fn parse_stmt(&mut self) {
        if self.at_kw(Keyword::Let) || self.at_kw(Keyword::Const) {
            self.parse_let_stmt();
            return;
        }
        // `invariant <expr>;` inside a loop body.
        if self.at_word("invariant") {
            self.builder.start_node(NodeKind::Contract);
            self.bump();
            self.parse_expr_bp(0, true);
            let _ = self.eat(TokenKind::Semi);
            self.builder.finish_node();
            return;
        }
        if self.at_item_start() {
            self.parse_item();
            return;
        }
        self.parse_expr_stmt();
    }

    pub fn parse_let_stmt(&mut self) {
        self.builder.start_node(NodeKind::LetStmt);
        self.bump(); // let | const
        if self.at_kw(Keyword::Mut) {
            self.bump();
        }
        self.parse_pattern();
        if self.eat(TokenKind::Colon) {
            self.parse_ty();
        }
        if self.eat(TokenKind::Eq) {
            self.parse_expr_bp(0, true);
        } else {
            self.error_here(&format!(
                "expected `=` and an initialiser, found {}",
                self.describe_peek()
            ));
            // Recover at the value: `let x 1;` keeps its `1` and its `;`
            // instead of cascading into a second diagnostic.
            if self.can_start_expr() {
                self.parse_expr_bp(0, true);
            }
        }
        if !self.eat(TokenKind::Semi) {
            // One diagnostic for the missing terminator; the next statement
            // is then parsed normally instead of cascading.
            self.error_here("expected `;`");
        }
        self.builder.finish_node();
    }

    fn parse_expr_stmt(&mut self) {
        let cp = self.checkpoint();
        self.parse_expr_bp(0, true);
        let semi = self.eat(TokenKind::Semi);
        let block_like = self.last_expr_was_block_like();
        self.builder.start_node_at(NodeKind::ExprStmt, cp);
        if semi {
            // The `;` was emitted into the enclosing node after the
            // expression; start_node_at has just moved it inside ExprStmt.
        }
        self.builder.finish_node();
        if !semi && !block_like && !self.at(TokenKind::RBrace) && !self.at_eof() {
            self.error_here("expected `;`");
        }
    }

    /// Whether the expression just parsed ended in `}`, in which case a
    /// following `;` is optional. Determined from the last significant token
    /// emitted: track it by peeking at the token before the cursor.
    fn last_expr_was_block_like(&self) -> bool {
        let mut index = self.pos;
        while index > 0 {
            index -= 1;
            let token = &self.tokens[index];
            if token.kind.is_trivia() {
                continue;
            }
            return token.kind == TokenKind::RBrace;
        }
        false
    }
}

impl<'a> Parser<'a> {
    /// Whether the cursor sits at a token that can start an item (after any
    /// `pub` / `unsafe` / `extern` prefix tokens are accounted for by
    /// [`Parser::parse_item`]'s own lookahead).
    pub fn at_item_start(&self) -> bool {
        if self.at_any_kw(&[
            Keyword::Fn,
            Keyword::Struct,
            Keyword::Enum,
            Keyword::Trait,
            Keyword::Impl,
            Keyword::Type,
            Keyword::Mod,
            Keyword::Import,
            Keyword::Const,
            Keyword::Pub,
        ]) {
            return true;
        }
        // `unsafe` and `extern` only start an item when a function follows;
        // otherwise `unsafe { ... }` is an expression.
        if self.at_kw(Keyword::Unsafe) {
            return self.peek2_kind() == TokenKind::Keyword(Keyword::Fn);
        }
        if self.at_word("async") {
            return self.peek2_kind() == TokenKind::Keyword(Keyword::Fn);
        }
        if self.at_kw(Keyword::Extern) {
            return match self.peek2_kind() {
                TokenKind::Keyword(Keyword::Fn) => true,
                TokenKind::Str | TokenKind::RawStr => {
                    self.peek3_kind() == TokenKind::Keyword(Keyword::Fn)
                }
                _ => false,
            };
        }
        self.at(TokenKind::At) || self.at_contextual_decl_start()
    }
}
