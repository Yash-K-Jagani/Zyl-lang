//! The parser core: a cursor over the lossless token stream plus the tree
//! builder.
//!
//! The cursor only ever moves forward. Looking ahead never emits a token;
//! consuming one first emits any preceding trivia into the enclosing node and
//! then the token itself, so every byte lands in the tree exactly once and in
//! order. Constructs are parsed by `start_node` / `finish_node` pairs, with
//! [`TreeBuilder::start_node_at`] for operators that wrap an already-parsed
//! left-hand side.
//!
//! Recovery is local: a failed `expect` reports one `E0001` and leaves the
//! offending token in place; the caller then synchronises to a recovery set
//! (`;`, `}`, a closing delimiter, or an item keyword) and continues. A guard
//! counter bounds recursion so adversarial input cannot overflow the stack.

use zyl_common::{Diagnostic, FileId, Span};
use zyl_lexer::{Keyword, Token, TokenKind};

use crate::builder::{Checkpoint, TreeBuilder};
use crate::node::NodeKind;

/// The one code every parse error carries today.
pub const E_UNEXPECTED: &str = "E0001";
/// Nesting deeper than this is reported rather than recursed into.
pub const MAX_DEPTH: usize = 200;

/// Parse a whole file. Lexical diagnostics come first, then parser
/// diagnostics, each in source order within its group. The tree is lossless
/// even when there are diagnostics.
pub fn parse(source: &str, file: FileId) -> (crate::tree::Tree, Vec<Diagnostic>) {
    let (tokens, mut diagnostics) = zyl_lexer::lex(source, file);
    let mut parser = Parser::new(source, file, tokens);
    parser.parse_file();
    diagnostics.extend(parser.diagnostics);
    (parser.builder.finish(), diagnostics)
}

pub struct Parser<'a> {
    pub source: &'a str,
    pub file: FileId,
    /// Every token, trivia included. The last one is `Eof`.
    pub tokens: Vec<Token>,
    /// Raw index of the next token not yet emitted into the tree.
    pub pos: usize,
    pub builder: TreeBuilder,
    pub diagnostics: Vec<Diagnostic>,
    depth: usize,
    /// Set once the final `Eof` token has been emitted.
    eof_emitted: bool,
}

impl<'a> Parser<'a> {
    pub fn new(source: &'a str, file: FileId, tokens: Vec<Token>) -> Self {
        Self {
            source,
            file,
            tokens,
            pos: 0,
            builder: TreeBuilder::new(file),
            diagnostics: Vec::new(),
            depth: 0,
            eof_emitted: false,
        }
    }

    // -- looking ahead (emits nothing) ------------------------------------

    pub fn eof_token(&self) -> Token {
        self.tokens
            .last()
            .copied()
            .unwrap_or_else(|| Token::new(TokenKind::Eof, Span::empty(self.file, 0)))
    }

    /// The `n`-th significant token from the cursor (`0` is the next one).
    pub fn peek_nth(&self, n: usize) -> Token {
        let mut seen = 0usize;
        let mut index = self.pos;
        loop {
            match self.tokens.get(index) {
                None => return self.eof_token(),
                Some(token) => {
                    if !token.kind.is_trivia() {
                        if seen == n {
                            return *token;
                        }
                        seen += 1;
                    }
                    index += 1;
                }
            }
        }
    }

    pub fn peek(&self) -> Token {
        self.peek_nth(0)
    }

    pub fn peek_kind(&self) -> TokenKind {
        self.peek().kind
    }

    pub fn peek2_kind(&self) -> TokenKind {
        self.peek_nth(1).kind
    }

    pub fn peek3_kind(&self) -> TokenKind {
        self.peek_nth(2).kind
    }

    pub fn at(&self, kind: TokenKind) -> bool {
        self.peek_kind() == kind
    }

    pub fn at_kw(&self, keyword: Keyword) -> bool {
        self.peek_kind() == TokenKind::Keyword(keyword)
    }

    pub fn at_any_kw(&self, keywords: &[Keyword]) -> bool {
        matches!(self.peek_kind(), TokenKind::Keyword(kw) if keywords.contains(&kw))
    }

    pub fn at_eof(&self) -> bool {
        if self.eof_emitted {
            return true;
        }
        self.at(TokenKind::Eof)
    }

    pub fn at_ident(&self) -> bool {
        self.at(TokenKind::Ident)
    }

    /// Whether the next significant token is the identifier `text`.
    pub fn at_word(&self, text: &str) -> bool {
        self.peek().kind == TokenKind::Ident && self.peek().text(self.source) == text
    }

    pub fn peek_text(&self) -> &'a str {
        self.peek().text(self.source)
    }

    // -- consuming (emits trivia, then the token) --------------------------

    /// Emit any trivia tokens waiting at the cursor into the enclosing node.
    pub fn bump_trivia(&mut self) {
        while let Some(token) = self.tokens.get(self.pos) {
            if token.kind.is_trivia() {
                let token = *token;
                self.builder.token(token);
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    /// Consume and emit the next significant token. At end of file the `Eof`
    /// token is emitted exactly once; further calls are no-ops returning it.
    pub fn bump(&mut self) -> Token {
        if self.eof_emitted {
            return self.eof_token();
        }
        self.bump_trivia();
        match self.tokens.get(self.pos).copied() {
            None => {
                let eof = self.eof_token();
                self.builder.token(eof);
                self.eof_emitted = true;
                eof
            }
            Some(token) => {
                self.builder.token(token);
                self.pos += 1;
                if token.kind == TokenKind::Eof {
                    self.eof_emitted = true;
                }
                token
            }
        }
    }

    pub fn eat(&mut self, kind: TokenKind) -> bool {
        if self.at(kind) {
            self.bump();
            true
        } else {
            false
        }
    }

    pub fn eat_kw(&mut self, keyword: Keyword) -> bool {
        self.eat(TokenKind::Keyword(keyword))
    }

    /// Consume `kind`, or report one `E0001` (`expected <what>`) at the next
    /// token and leave it unconsumed.
    pub fn expect(&mut self, kind: TokenKind, what: &str) -> bool {
        if self.eat(kind) {
            return true;
        }
        self.error_here(&format!("expected {what}"));
        false
    }

    /// Split a `>>` (or `>>=`) token under the cursor into two `>` tokens (or
    /// `>` and `>=`). This is how nested generic closers such as
    /// `Vec<Vec<int>>` parse without a turbofish or lexer lookahead: only the
    /// type parser asks for this, and only before the token is emitted.
    pub fn split_shr(&mut self) -> bool {
        self.bump_trivia();
        let Some(token) = self.tokens.get(self.pos).copied() else {
            return false;
        };
        let (second, second_len) = match token.kind {
            TokenKind::Shr => (TokenKind::Gt, 1u32),
            TokenKind::ShrEq => (TokenKind::GtEq, 2u32),
            _ => return false,
        };
        let first = Token::new(
            TokenKind::Gt,
            Span::new(token.span.file, token.span.start, token.span.start + 1),
        );
        let rest = Token::new(
            second,
            Span::new(
                token.span.file,
                token.span.start + 1,
                token.span.start + 1 + second_len,
            ),
        );
        self.tokens[self.pos] = first;
        self.tokens.insert(self.pos + 1, rest);
        true
    }

    pub fn checkpoint(&self) -> Checkpoint {
        self.builder.checkpoint()
    }

    // -- diagnostics --------------------------------------------------------

    /// Report an error at the next significant token. Duplicate reports at
    /// the same span collapse into one, which keeps recovery from cascading.
    pub fn error_here(&mut self, message: &str) -> bool {
        let span = self.peek().span;
        self.push_error(span, message)
    }

    pub fn error_at(&mut self, span: Span, message: &str) -> bool {
        self.push_error(span, message)
    }

    fn push_error(&mut self, span: Span, message: &str) -> bool {
        if let Some(last) = self.diagnostics.last()
            && last.code.0 == E_UNEXPECTED
            && last.primary.span == span
            && last.message == message
        {
            return false;
        }
        self.diagnostics.push(
            Diagnostic::error(E_UNEXPECTED, message.to_string(), span).with_primary_label("here"),
        );
        true
    }

    /// Describe the next token for a message: its spelling in backticks, or
    /// `end of file` at the end.
    pub fn describe_peek(&self) -> String {
        let token = self.peek();
        if token.kind == TokenKind::Eof {
            "end of file".to_string()
        } else {
            format!("`{}`", token.text(self.source))
        }
    }

    // -- recursion guard ----------------------------------------------------

    /// Enter a nested construct. Returns `false` (and reports) past the limit.
    pub fn enter(&mut self) -> bool {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            self.error_here("expression is nested too deeply");
            false
        } else {
            true
        }
    }

    pub fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    // -- top level ----------------------------------------------------------

    pub fn parse_file(&mut self) {
        self.builder.start_node(NodeKind::SourceFile);
        while !self.at_eof() {
            let before = self.pos;
            self.parse_item();
            if self.pos == before && !self.at_eof() {
                // Defensive: every item parser must make progress.
                self.skip_one_into_error();
            }
        }
        // Emit trailing trivia and finally the EOF token into the root.
        while !self.eof_emitted {
            let before = self.pos;
            self.bump();
            if self.pos == before {
                break;
            }
        }
        self.builder.finish_node();
    }

    /// Consume one significant token into a fresh `Error` node.
    pub fn skip_one_into_error(&mut self) {
        if self.at_eof() {
            return;
        }
        self.builder.start_node(NodeKind::Error);
        self.bump();
        self.builder.finish_node();
    }

    /// Consume tokens into an `Error` node until the next significant token
    /// is in `sync` (left in place), or a `;` has been consumed, or the end of
    /// the file is reached. Always stops at `Eof`.
    pub fn sync(&mut self, sync_kinds: &[TokenKind], sync_keywords: &[Keyword]) {
        if self.at_eof() {
            return;
        }
        self.builder.start_node(NodeKind::Error);
        loop {
            if self.at_eof() {
                break;
            }
            let kind = self.peek_kind();
            // A synchronising `;` is consumed (it terminates the bad
            // construct); other synchronisation tokens are left in place
            // for the enclosing parser to handle.
            if kind == TokenKind::Semi && sync_kinds.contains(&kind) {
                self.bump();
                break;
            }
            if kind != TokenKind::Unknown
                && (sync_kinds.contains(&kind)
                    || matches!(kind, TokenKind::Keyword(kw) if sync_keywords.contains(&kw)))
            {
                break;
            }
            let token = self.bump();
            if token.kind == TokenKind::Semi {
                break;
            }
            if kind == TokenKind::RBrace {
                break;
            }
        }
        self.builder.finish_node();
    }

    /// The standard recovery set: `;`, `}`, and any item keyword.
    pub fn sync_standard(&mut self) {
        self.sync(
            &[TokenKind::Semi, TokenKind::RBrace],
            &[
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
            ],
        );
    }
}
