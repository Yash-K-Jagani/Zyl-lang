//! Type syntax.
//!
//! Types are the one place generic arguments (`<...>`) appear. Because the
//! lexer is longest-match, a nested closer arrives as one `>>` token; the
//! type parser splits it with [`Parser::split_shr`] when it needs a `>`.
//! That is the whole trick that makes `Vec<Vec<int>>` unambiguous in
//! expression position `a < b` comparisons need no lookahead heuristics.

use zyl_lexer::{Keyword, TokenKind};

use crate::node::NodeKind;
use crate::parser::Parser;

impl<'a> Parser<'a> {
    /// Parse a type. On an unexpected token an empty `PathType` node is
    /// produced and one diagnostic reported; the token is left in place.
    pub fn parse_ty(&mut self) {
        if !self.enter() {
            self.builder.start_node(NodeKind::PathType);
            self.builder.finish_node();
            self.leave();
            return;
        }
        match self.peek_kind() {
            TokenKind::Primitive(_) => {
                self.builder.start_node(NodeKind::PathType);
                self.bump();
                self.builder.finish_node();
            }
            TokenKind::Keyword(Keyword::Dyn) => {
                self.builder.start_node(NodeKind::DynType);
                self.bump();
                self.builder.start_node(NodeKind::PathType);
                self.parse_path_inner(true);
                self.builder.finish_node();
                while self.eat(TokenKind::Plus) {
                    self.parse_bound();
                }
                self.builder.finish_node();
            }
            TokenKind::Amp => {
                self.builder.start_node(NodeKind::RefType);
                self.bump();
                self.eat_kw(Keyword::Mut);
                self.parse_ty();
                self.builder.finish_node();
            }
            TokenKind::Star => {
                // Raw pointers: `*const T` and `*mut T`.
                self.builder.start_node(NodeKind::RefType);
                self.bump();
                if !self.eat_kw(Keyword::Const) {
                    self.eat_kw(Keyword::Mut);
                }
                self.parse_ty();
                self.builder.finish_node();
            }
            TokenKind::LBracket => {
                // The kind (`[`T`]` vs `[`T; N`]`) is known only at the `;`,
                // so start after the element type and wrap with a checkpoint.
                let cp = self.checkpoint();
                self.bump();
                self.parse_ty();
                let is_array = self.at(TokenKind::Semi);
                self.builder.start_node_at(
                    if is_array {
                        NodeKind::ArrayType
                    } else {
                        NodeKind::SliceType
                    },
                    cp,
                );
                if is_array {
                    self.bump(); // ;
                    self.parse_expr_bp(0, true);
                }
                self.expect(TokenKind::RBracket, "`]`");
                self.builder.finish_node();
            }
            TokenKind::LParen => {
                if self.paren_type_shape() == ParenShape::Unit {
                    self.builder.start_node(NodeKind::UnitType);
                    self.bump();
                    self.expect(TokenKind::RParen, "`)`");
                    self.builder.finish_node();
                } else if self.paren_type_shape() == ParenShape::Tuple {
                    self.builder.start_node(NodeKind::TupleType);
                    self.bump();
                    loop {
                        if self.at(TokenKind::RParen) || self.at_eof() {
                            break;
                        }
                        self.parse_ty();
                        if !self.eat(TokenKind::Comma) {
                            break;
                        }
                        if self.at(TokenKind::RParen) {
                            break;
                        }
                    }
                    self.expect(TokenKind::RParen, "`)`");
                    self.builder.finish_node();
                } else {
                    // `(T)` is not a tuple (arity is at least 2) and not a
                    // grouping: it is a parse error naming the rule. The
                    // inner type is still parsed so recovery continues.
                    let open_span = self.peek().span;
                    self.bump();
                    self.parse_ty();
                    self.expect(TokenKind::RParen, "`)`");
                    self.error_at(
                        open_span,
                        "expected `,` after the type: tuples have arity at least 2",
                    );
                }
            }
            TokenKind::Keyword(Keyword::Fn) => {
                // Function-pointer type: `fn(A, B) -> R`.
                self.builder.start_node(NodeKind::FnType);
                self.bump();
                self.expect(TokenKind::LParen, "`(`");
                loop {
                    if self.at(TokenKind::RParen) || self.at_eof() {
                        break;
                    }
                    self.parse_ty();
                    if !self.eat(TokenKind::Comma) {
                        break;
                    }
                    if self.at(TokenKind::RParen) {
                        break;
                    }
                }
                self.expect(TokenKind::RParen, "`)`");
                self.expect(TokenKind::Arrow, "`->`");
                self.parse_ty();
                self.builder.finish_node();
            }
            TokenKind::Ident
            | TokenKind::Keyword(Keyword::Crate | Keyword::SelfValue | Keyword::SelfType) => {
                self.builder.start_node(NodeKind::PathType);
                self.parse_path_inner(true);
                self.builder.finish_node();
            }
            _ => {
                self.error_here(&format!("expected a type, found {}", self.describe_peek()));
                self.builder.start_node(NodeKind::PathType);
                self.builder.finish_node();
            }
        }
        self.leave();
    }

    /// What a `(` at the cursor opens, decided by scanning significance:
    /// `()` is the unit, `(T, ...)` a tuple, `(T)` a parenthesised type.
    fn paren_type_shape(&self) -> ParenShape {
        let mut index = self.pos;
        let mut depth = 0i32;
        let mut saw_comma_at_top = false;
        let mut tokens = 0usize;
        while let Some(token) = self.tokens.get(index) {
            index += 1;
            if token.kind.is_trivia() || token.kind == TokenKind::Eof {
                if token.kind == TokenKind::Eof {
                    break;
                }
                continue;
            }
            tokens += 1;
            match token.kind {
                TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => depth += 1,
                TokenKind::RParen => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                TokenKind::RBracket | TokenKind::RBrace => depth -= 1,
                TokenKind::Comma if depth == 1 => saw_comma_at_top = true,
                _ => {}
            }
            if depth <= 0 {
                break;
            }
        }
        if tokens <= 2 {
            ParenShape::Unit
        } else if saw_comma_at_top {
            ParenShape::Tuple
        } else {
            ParenShape::Parenthesised
        }
    }

    /// Parse a path with no generic arguments: `crate`, `self`, `Self`, or
    /// identifiers joined by `::`. Produces a `PathExpr` node when not already
    /// inside a type node; callers in type position use `parse_path_inner`.
    pub fn parse_path(&mut self) {
        self.builder.start_node(NodeKind::PathExpr);
        self.parse_path_inner(false);
        self.builder.finish_node();
    }

    /// Path segments into the enclosing node, followed by `<...>` generic
    /// arguments when `allow_generics` (type position only).
    pub fn parse_path_inner(&mut self, allow_generics: bool) {
        // Leading segment.
        match self.peek_kind() {
            TokenKind::Ident
            | TokenKind::Keyword(Keyword::Crate | Keyword::SelfValue | Keyword::SelfType) => {
                self.bump();
            }
            _ => {
                self.error_here(&format!("expected a name, found {}", self.describe_peek()));
                return;
            }
        }
        loop {
            // Stop before `::{`, which starts an import tree.
            if self.at(TokenKind::ColonColon) && self.peek_nth(1).kind == TokenKind::LBrace {
                break;
            }
            // Turbofish in expression position: `path::<T, U>::next`.
            if !allow_generics
                && self.at(TokenKind::ColonColon)
                && self.peek_nth(1).kind == TokenKind::Lt
            {
                self.bump();
                self.parse_generic_args();
                continue;
            }
            if !self.at(TokenKind::ColonColon) {
                break;
            }
            self.bump();
            match self.peek_kind() {
                TokenKind::Ident
                | TokenKind::Keyword(Keyword::Crate | Keyword::SelfValue | Keyword::SelfType) => {
                    self.bump();
                }
                // A glob segment parses (the token stays in the tree) so
                // semantics can report it precisely as E7003.
                TokenKind::Star => {
                    self.bump();
                }
                _ => {
                    self.error_here(&format!(
                        "expected a name after `::`, found {}",
                        self.describe_peek()
                    ));
                    break;
                }
            }
        }
        if allow_generics && self.at(TokenKind::Lt) {
            self.parse_generic_args();
        }
    }

    /// `<T, U>` in type position. The closing `>` may arrive fused with the
    /// next one (`>>`); [`Parser::split_shr`] unfuses it.
    pub fn parse_generic_args(&mut self) {
        self.builder.start_node(NodeKind::GenericArgs);
        self.bump(); // <
        loop {
            if self.at(TokenKind::Gt) || self.at(TokenKind::Shr) || self.at_eof() {
                break;
            }
            self.parse_ty();
            if self.at(TokenKind::Lt) {
                // A stray `<` here usually means a missing `>` earlier.
                self.error_here("expected `,` or `>` in generic arguments");
                break;
            }
            if !self.eat(TokenKind::Comma) {
                break;
            }
            if self.at(TokenKind::Gt) || self.at(TokenKind::Shr) || self.at(TokenKind::ShrEq) {
                break;
            }
        }
        if self.at(TokenKind::Shr) || self.at(TokenKind::ShrEq) {
            self.split_shr();
        }
        self.expect(TokenKind::Gt, "`>`");
        self.builder.finish_node();
    }

    /// `<T: Bound + Bound, U>` after a declaration name.
    pub fn parse_generic_params(&mut self) {
        self.builder.start_node(NodeKind::GenericParams);
        self.bump(); // <
        loop {
            if self.at(TokenKind::Gt) || self.at(TokenKind::Shr) || self.at_eof() {
                break;
            }
            self.parse_generic_param();
            if !self.eat(TokenKind::Comma) {
                break;
            }
            if self.at(TokenKind::Gt) || self.at(TokenKind::Shr) {
                break;
            }
        }
        if self.at(TokenKind::Shr) || self.at(TokenKind::ShrEq) {
            self.split_shr();
        }
        self.expect(TokenKind::Gt, "`>`");
        self.builder.finish_node();
    }

    pub fn parse_generic_param(&mut self) {
        self.builder.start_node(NodeKind::GenericParam);
        if self.at_ident() {
            self.bump();
        } else {
            self.error_here(&format!(
                "expected a generic parameter name, found {}",
                self.describe_peek()
            ));
        }
        if self.eat(TokenKind::Colon) {
            self.parse_bound();
            while self.eat(TokenKind::Plus) {
                self.parse_bound();
            }
        }
        self.builder.finish_node();
    }

    /// One trait bound: a path type (`Ord`, `crate::Foo`) — `dyn` and `&`
    /// are not bounds.
    pub fn parse_bound(&mut self) {
        self.builder.start_node(NodeKind::Bound);
        self.builder.start_node(NodeKind::PathType);
        self.parse_path_inner(true);
        self.builder.finish_node();
        self.builder.finish_node();
    }

    /// A `where` clause of predicates `T: Bound + Bound`. A refinement
    /// (`where 0..=100`) is parsed by the type-alias item instead, because it
    /// is an expression, not a predicate.
    pub fn parse_where_clause(&mut self) {
        self.builder.start_node(NodeKind::WhereClause);
        self.bump(); // where
        loop {
            self.builder.start_node(NodeKind::WherePredicate);
            self.parse_ty();
            if self.eat(TokenKind::Colon) {
                self.parse_bound();
                while self.eat(TokenKind::Plus) {
                    self.parse_bound();
                }
            } else {
                self.error_here("expected `:` and a bound in a `where` clause");
            }
            self.builder.finish_node();
            if !self.eat(TokenKind::Comma) {
                break;
            }
            // A following `{`, `=`, `;` or keyword ends the clause even
            // though the comma was consumed.
            if matches!(
                self.peek_kind(),
                TokenKind::LBrace
                    | TokenKind::Eq
                    | TokenKind::Semi
                    | TokenKind::Keyword(Keyword::Fn)
            ) {
                break;
            }
            if self.at_eof() {
                break;
            }
        }
        self.builder.finish_node();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParenShape {
    Unit,
    Tuple,
    Parenthesised,
}
