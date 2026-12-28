//! Item syntax: functions, structs, enums, traits, impls, type aliases,
//! modules, imports and constants.
//!
//! Every item may carry `pub`, `unsafe fn`, `extern "C" fn` and attributes
//! (`@name(args)`). Modifiers and attributes are children of the item node,
//! in source order.

use zyl_lexer::{Keyword, TokenKind};

use crate::node::NodeKind;
use crate::parser::Parser;

impl<'a> Parser<'a> {
    /// Parse one item. On an unrecognised start, one diagnostic is reported
    /// and tokens are consumed into an `Error` node up to the recovery set.
    pub fn parse_item(&mut self) {
        // Attributes come first and are their own nodes when they precede an
        // item we can still recognise; when nothing follows, they belong to
        // the error.
        let mut saw_attribute = false;
        while self.at(TokenKind::At) {
            self.parse_attribute();
            saw_attribute = true;
        }

        match self.item_ahead() {
            Some(ItemKind::Fn) => self.parse_fn_item(),
            Some(ItemKind::Struct) => self.parse_struct_item(),
            Some(ItemKind::Enum) => self.parse_enum_item(),
            Some(ItemKind::Trait) => self.parse_trait_item(),
            Some(ItemKind::Impl) => self.parse_impl_item(),
            Some(ItemKind::TypeAlias) => self.parse_type_alias_item(false),
            Some(ItemKind::Mod) => self.parse_mod_item(),
            Some(ItemKind::Import) => self.parse_import_item(),
            Some(ItemKind::ConstItem) => self.parse_const_item(),
            Some(ItemKind::ExternBlock) => self.parse_extern_block(),
            Some(ItemKind::Service) => self.parse_service_item(),
            Some(ItemKind::Layer) => self.parse_layer_item(),
            Some(ItemKind::Bundle) => self.parse_bundle_item(),
            Some(ItemKind::Test) => self.parse_test_item(),
            None => {
                let _ = saw_attribute;
                // Module-scope recovery for `test { ... }` with a missing
                // string literal (`test` cannot start any other item here).
                if self.at_word("test") {
                    self.parse_test_item();
                    return;
                }
                self.error_here(&format!("expected an item, found {}", self.describe_peek()));
                self.sync_standard();
            }
        }
    }

    /// Whether the cursor sits at one of the contextual declaration items
    /// (`service`, `layer`, `bundle`, `test`) in its recognised form.
    pub(crate) fn at_contextual_decl_start(&self) -> bool {
        matches!(self.item_ahead(), Some(kind) if kind.is_contextual_decl())
    }

    /// Look past `pub`, `unsafe`, `extern` and an optional `"C"` literal to
    /// the keyword (or contextual declaration word) that decides the item kind.
    pub(crate) fn item_ahead(&self) -> Option<ItemKind> {
        let mut offset = 0usize;
        let mut saw_extern = false;
        loop {
            if let Some(kind) = self.contextual_item_at(offset) {
                return Some(kind);
            }
            match self.peek_nth(offset).kind {
                TokenKind::Keyword(Keyword::Pub) | TokenKind::Keyword(Keyword::Unsafe) => {
                    offset += 1
                }
                TokenKind::Keyword(Keyword::Extern) => {
                    saw_extern = true;
                    offset += 1;
                    if matches!(
                        self.peek_nth(offset).kind,
                        TokenKind::Str | TokenKind::RawStr
                    ) {
                        offset += 1;
                    }
                }
                TokenKind::LBrace if saw_extern => return Some(ItemKind::ExternBlock),
                TokenKind::Keyword(Keyword::Fn) => return Some(ItemKind::Fn),
                // Contextual `async`: an identifier directly before `fn`.
                TokenKind::Ident
                    if self.peek_nth(offset).text(self.source) == "async"
                        && self.peek_nth(offset + 1).kind == TokenKind::Keyword(Keyword::Fn) =>
                {
                    offset += 1
                }
                TokenKind::Keyword(Keyword::Struct) => return Some(ItemKind::Struct),
                TokenKind::Keyword(Keyword::Enum) => return Some(ItemKind::Enum),
                TokenKind::Keyword(Keyword::Trait) => return Some(ItemKind::Trait),
                TokenKind::Keyword(Keyword::Impl) => return Some(ItemKind::Impl),
                TokenKind::Keyword(Keyword::Type) => return Some(ItemKind::TypeAlias),
                TokenKind::Keyword(Keyword::Mod) => return Some(ItemKind::Mod),
                TokenKind::Keyword(Keyword::Import) => return Some(ItemKind::Import),
                TokenKind::Keyword(Keyword::Const) => return Some(ItemKind::ConstItem),
                _ => return None,
            }
        }
    }

    /// Contextual declaration lookahead at significant-token offset `offset`.
    fn contextual_item_at(&self, offset: usize) -> Option<ItemKind> {
        let token = self.peek_nth(offset);
        if token.kind != TokenKind::Ident {
            return None;
        }
        match token.text(self.source) {
            "service" if self.peek_nth(offset + 1).kind == TokenKind::Ident => {
                Some(ItemKind::Service)
            }
            "layer" if self.peek_nth(offset + 1).kind == TokenKind::Ident => Some(ItemKind::Layer),
            "bundle" if self.peek_nth(offset + 1).kind == TokenKind::Ident => {
                // `bundle Name<T> = ...`: find `=` after the optional generics.
                let mut index = offset + 2;
                if self.peek_nth(index).kind == TokenKind::Lt {
                    let mut depth = 0i32;
                    loop {
                        match self.peek_nth(index).kind {
                            TokenKind::Lt => depth += 1,
                            TokenKind::Gt => depth -= 1,
                            TokenKind::Shr => depth -= 2,
                            TokenKind::Eof
                            | TokenKind::Semi
                            | TokenKind::LBrace
                            | TokenKind::RBrace => return None,
                            _ => {}
                        }
                        index += 1;
                        if depth <= 0 {
                            break;
                        }
                    }
                }
                (self.peek_nth(index).kind == TokenKind::Eq).then_some(ItemKind::Bundle)
            }
            "test"
                if matches!(
                    self.peek_nth(offset + 1).kind,
                    TokenKind::Str | TokenKind::RawStr
                ) =>
            {
                Some(ItemKind::Test)
            }
            _ => None,
        }
    }

    /// `pub`, `unsafe`, `extern "C"` prefixes, in source order. Returns
    /// whether an `extern` prefix was seen (its declaration may end in `;`).
    fn eat_item_prefixes(&mut self) -> bool {
        let mut saw_extern = false;
        loop {
            // Contextual `async` prefix (only before `fn`).
            if self.at_word("async") && self.peek2_kind() == TokenKind::Keyword(Keyword::Fn) {
                self.bump();
                continue;
            }
            if self.eat_kw(Keyword::Pub) || self.eat_kw(Keyword::Unsafe) {
                continue;
            }
            if self.eat_kw(Keyword::Extern) {
                saw_extern = true;
                if matches!(self.peek_kind(), TokenKind::Str | TokenKind::RawStr) {
                    self.bump();
                }
                continue;
            }
            break;
        }
        saw_extern
    }

    fn parse_attribute(&mut self) {
        self.builder.start_node(NodeKind::Attribute);
        self.bump(); // @
        if self.at_ident() || self.at_kw(Keyword::Crate) {
            self.bump();
            while self.at(TokenKind::ColonColon) && self.peek_nth(1).kind == TokenKind::Ident {
                self.bump();
                self.bump();
            }
        } else {
            self.error_here(&format!(
                "expected an attribute name after `@`, found {}",
                self.describe_peek()
            ));
        }
        if self.eat(TokenKind::LParen) {
            loop {
                if self.at(TokenKind::RParen) || self.at_eof() {
                    break;
                }
                if self.can_start_expr() {
                    self.parse_expr_bp(0, true);
                } else {
                    self.bump();
                }
                if !self.eat(TokenKind::Comma) {
                    break;
                }
            }
            self.expect(TokenKind::RParen, "`)`");
        }
        self.builder.finish_node();
    }

    // -- functions ---------------------------------------------------------

    pub fn parse_fn_item(&mut self) {
        self.parse_fn_like(FnBody::Required);
    }

    /// A function declaration. `required` bodies end in a block; trait
    /// signatures may instead end in `;`.
    fn parse_fn_like(&mut self, body: FnBody) {
        self.builder.start_node(NodeKind::Fn);
        let is_extern = self.eat_item_prefixes();
        self.expect_kw(Keyword::Fn);
        if self.at_ident() {
            self.bump();
        } else {
            self.error_here(&format!(
                "expected a function name, found {}",
                self.describe_peek()
            ));
        }
        self.parse_optional_generic_params();
        self.parse_param_list();
        if self.eat(TokenKind::Arrow) {
            self.parse_ty();
        }
        // A missing `-> T` is not a parse error: semantics reports it as
        // E2004 (R15), because the tree shape is still well-formed.
        if self.at_word("needs") {
            self.parse_needs_clause();
        }
        self.parse_contracts();
        if self.at_kw(Keyword::Where) {
            self.parse_where_clause();
        }
        match body {
            FnBody::Required => {
                if self.at(TokenKind::LBrace) {
                    self.parse_block();
                } else if is_extern && self.eat(TokenKind::Semi) {
                    // `extern "C" fn puts(...) -> int;` — a declaration.
                } else {
                    self.error_here(&format!("expected a block, found {}", self.describe_peek()));
                    self.sync_standard();
                }
            }
            FnBody::Optional => {
                if self.at(TokenKind::LBrace) {
                    self.parse_block();
                } else {
                    self.expect(TokenKind::Semi, "`;` or a block");
                }
            }
            FnBody::External => {
                if self.eat(TokenKind::LBrace) {
                    // Foreign declarations have no Zyl body.
                    self.error_here("an `extern` declaration has no body");
                    self.parse_block();
                } else {
                    self.expect(TokenKind::Semi, "`;` after an `extern` declaration");
                }
            }
        }
        self.builder.finish_node();
    }

    /// `extern "C" { fn puts(s: &str) -> int; ... }`. Only function
    /// declarations belong in the block; anything else is one diagnostic
    /// and skipped to the closing brace.
    fn parse_extern_block(&mut self) {
        self.builder.start_node(NodeKind::ExternBlock);
        self.eat_item_prefixes();
        while !self.at(TokenKind::LBrace) && !self.at_eof() {
            self.bump();
        }
        self.expect(TokenKind::LBrace, "`{`");
        while !self.at(TokenKind::RBrace) && !self.at_eof() {
            let ahead = self.item_ahead();
            if ahead == Some(ItemKind::Fn) {
                self.parse_fn_like(FnBody::External);
            } else if ahead.is_some_and(ItemKind::is_contextual_decl) {
                // Accepted as a declaration node so semantics can report the
                // misplaced declaration (E9006).
                self.parse_contextual_item();
            } else {
                self.error_here(&format!(
                    "only function declarations belong in an `extern` block, found {}",
                    self.describe_peek()
                ));
                self.sync_standard();
            }
        }
        self.expect(TokenKind::RBrace, "`}`");
        self.builder.finish_node();
    }

    fn parse_contextual_item(&mut self) {
        match self.item_ahead() {
            Some(ItemKind::Service) => self.parse_service_item(),
            Some(ItemKind::Layer) => self.parse_layer_item(),
            Some(ItemKind::Bundle) => self.parse_bundle_item(),
            Some(ItemKind::Test) => self.parse_test_item(),
            _ => {}
        }
    }

    fn expect_word(&mut self, word: &str) -> bool {
        if self.at_word(word) {
            self.bump();
            true
        } else {
            self.error_here(&format!("expected `{word}`"));
            false
        }
    }

    pub(crate) fn can_start_path(&self) -> bool {
        self.at_ident()
            || self.at_kw(Keyword::Crate)
            || self.at_kw(Keyword::SelfValue)
            || self.at_kw(Keyword::SelfType)
    }

    /// `needs { A, B, }` after a function return type or a layer header.
    fn parse_needs_clause(&mut self) {
        self.builder.start_node(NodeKind::NeedsClause);
        self.expect_word("needs");
        if self.eat(TokenKind::LBrace) {
            loop {
                self.bump_trivia();
                if self.at(TokenKind::RBrace) || self.at_eof() {
                    break;
                }
                let before = self.pos;
                if self.can_start_path() {
                    self.parse_path();
                } else {
                    self.error_here(&format!(
                        "expected a service path in `needs`, found {}",
                        self.describe_peek()
                    ));
                    self.bump();
                    continue;
                }
                if !self.eat(TokenKind::Comma) {
                    if self.at(TokenKind::RBrace) || self.at_eof() {
                        break;
                    }
                    self.error_here(&format!(
                        "expected `,` or `}}` in `needs`, found {}",
                        self.describe_peek()
                    ));
                    if !self.can_start_path() {
                        break;
                    }
                }
                if self.pos == before && !self.at_eof() {
                    self.skip_one_into_error();
                }
            }
            self.expect(TokenKind::RBrace, "`}`");
        } else {
            self.error_here(&format!(
                "expected `{{` after `needs`, found {}",
                self.describe_peek()
            ));
        }
        self.builder.finish_node();
    }

    /// One service or layer operation. Superset shape: generics, contracts,
    /// `where`, and an optional body are all parsed so semantics owns the
    /// shape validation (E9006).
    fn parse_op_node(&mut self, kind: NodeKind) {
        self.builder.start_node(kind);
        self.expect_kw(Keyword::Fn);
        if self.at_ident() {
            self.bump();
        } else {
            self.error_here(&format!(
                "expected an operation name, found {}",
                self.describe_peek()
            ));
        }
        self.parse_optional_generic_params();
        self.parse_param_list();
        if self.eat(TokenKind::Arrow) {
            self.parse_ty();
        }
        self.parse_contracts();
        if self.at_kw(Keyword::Where) {
            self.parse_where_clause();
        }
        if self.at(TokenKind::LBrace) {
            self.parse_block();
        } else {
            self.expect(TokenKind::Semi, "`;` or a block");
        }
        self.builder.finish_node();
    }

    fn parse_service_item(&mut self) {
        self.builder.start_node(NodeKind::ServiceDecl);
        self.eat_item_prefixes();
        self.expect_word("service");
        self.expect_name("a service name");
        self.parse_optional_generic_params();
        if self.at_word("default") {
            self.bump();
            self.parse_path();
        }
        if self.eat(TokenKind::LBrace) {
            loop {
                self.bump_trivia();
                if self.at(TokenKind::RBrace) || self.at_eof() {
                    break;
                }
                let before = self.pos;
                if self.at_kw(Keyword::Fn) {
                    self.parse_op_node(NodeKind::ServiceOp);
                } else {
                    self.error_here(&format!(
                        "expected a service operation, found {}",
                        self.describe_peek()
                    ));
                    self.bump();
                }
                if self.pos == before && !self.at_eof() && !self.at(TokenKind::RBrace) {
                    self.skip_one_into_error();
                }
            }
            self.expect(TokenKind::RBrace, "`}`");
        } else {
            self.error_here(&format!("expected `{{`, found {}", self.describe_peek()));
        }
        self.builder.finish_node();
    }

    fn parse_layer_field(&mut self) {
        self.builder.start_node(NodeKind::LayerField);
        self.bump(); // let
        if self.at_kw(Keyword::Mut) {
            self.bump();
        }
        if self.at_ident() {
            self.bump();
        } else {
            self.error_here(&format!(
                "expected a field name, found {}",
                self.describe_peek()
            ));
        }
        if self.eat(TokenKind::Colon) {
            self.parse_ty();
        } else {
            self.error_here(&format!(
                "expected `:` and a field type, found {}",
                self.describe_peek()
            ));
        }
        self.expect(TokenKind::Eq, "`=`");
        self.parse_expr_bp(0, true);
        self.expect(TokenKind::Semi, "`;`");
        self.builder.finish_node();
    }

    fn parse_layer_item(&mut self) {
        self.builder.start_node(NodeKind::LayerDecl);
        self.eat_item_prefixes();
        self.expect_word("layer");
        self.expect_name("a layer name");
        self.parse_optional_generic_params();
        if self.at(TokenKind::LParen) {
            self.parse_param_list();
        }
        let had_colon = self.eat(TokenKind::Colon);
        if !had_colon {
            self.error_here(&format!("expected `:`, found {}", self.describe_peek()));
        }
        if self.can_start_path() {
            loop {
                self.parse_path();
                if !self.eat(TokenKind::Comma) {
                    break;
                }
                if !self.can_start_path() {
                    self.error_here(&format!(
                        "expected a service path, found {}",
                        self.describe_peek()
                    ));
                    break;
                }
            }
        } else if had_colon {
            self.error_here(&format!(
                "expected a service path, found {}",
                self.describe_peek()
            ));
        }
        if self.at_word("needs") {
            self.parse_needs_clause();
        }
        if self.eat(TokenKind::LBrace) {
            loop {
                self.bump_trivia();
                if self.at(TokenKind::RBrace) || self.at_eof() {
                    break;
                }
                let before = self.pos;
                if self.at_kw(Keyword::Let) {
                    self.parse_layer_field();
                } else if self.at_kw(Keyword::Fn) {
                    self.parse_op_node(NodeKind::LayerOp);
                } else {
                    self.error_here(&format!(
                        "expected a layer field or operation, found {}",
                        self.describe_peek()
                    ));
                    self.bump();
                }
                if self.pos == before && !self.at_eof() && !self.at(TokenKind::RBrace) {
                    self.skip_one_into_error();
                }
            }
            self.expect(TokenKind::RBrace, "`}`");
        } else {
            self.error_here(&format!("expected `{{`, found {}", self.describe_peek()));
        }
        self.builder.finish_node();
    }

    fn parse_bundle_item(&mut self) {
        self.builder.start_node(NodeKind::BundleDecl);
        self.eat_item_prefixes();
        self.expect_word("bundle");
        self.expect_name("a bundle name");
        self.parse_optional_generic_params();
        self.expect(TokenKind::Eq, "`=`");
        if self.eat(TokenKind::LBrace) {
            loop {
                self.bump_trivia();
                if self.at(TokenKind::RBrace) || self.at_eof() {
                    break;
                }
                let before = self.pos;
                if self.can_start_path() {
                    self.parse_path();
                } else {
                    self.error_here(&format!(
                        "expected a layer path in the bundle, found {}",
                        self.describe_peek()
                    ));
                    self.bump();
                    continue;
                }
                if !self.eat(TokenKind::Comma) {
                    if self.at(TokenKind::RBrace) || self.at_eof() {
                        break;
                    }
                    self.error_here(&format!(
                        "expected `,` or `}}` in the bundle list, found {}",
                        self.describe_peek()
                    ));
                    if !self.can_start_path() {
                        break;
                    }
                }
                if self.pos == before && !self.at_eof() {
                    self.skip_one_into_error();
                }
            }
            self.expect(TokenKind::RBrace, "`}`");
        } else {
            self.error_here(&format!("expected `{{`, found {}", self.describe_peek()));
        }
        self.expect(TokenKind::Semi, "`;`");
        self.builder.finish_node();
    }

    fn parse_test_item(&mut self) {
        self.builder.start_node(NodeKind::TestDecl);
        self.eat_item_prefixes();
        self.expect_word("test");
        if matches!(self.peek_kind(), TokenKind::Str | TokenKind::RawStr) {
            self.bump();
        } else {
            self.error_here(&format!(
                "expected a test name string literal, found {}",
                self.describe_peek()
            ));
        }
        if self.at(TokenKind::LParen) {
            self.parse_param_list();
        }
        if self.at_word("needs") {
            self.parse_needs_clause();
        }
        self.parse_block();
        self.builder.finish_node();
    }

    fn parse_optional_generic_params(&mut self) {
        if self.at(TokenKind::Lt) {
            self.parse_generic_params();
        }
    }

    pub fn parse_param_list(&mut self) {
        self.builder.start_node(NodeKind::ParamList);
        if !self.eat(TokenKind::LParen) {
            self.error_here(&format!("expected `(`, found {}", self.describe_peek()));
            self.builder.finish_node();
            return;
        }
        loop {
            if self.at(TokenKind::RParen) || self.at_eof() {
                break;
            }
            self.parse_param();
            if !self.eat(TokenKind::Comma) {
                break;
            }
            if self.at(TokenKind::RParen) {
                break;
            }
        }
        self.expect(TokenKind::RParen, "`)`");
        self.builder.finish_node();
    }

    fn parse_param(&mut self) {
        self.builder.start_node(NodeKind::Param);
        // `self`, `&self`, `&mut self`, `mut self`, `self: Type`.
        let mut is_self = self.at_kw(Keyword::SelfValue);
        if self.at(TokenKind::Amp) || self.at_kw(Keyword::Mut) {
            if self.at(TokenKind::Amp) {
                self.bump();
                self.eat_kw(Keyword::Mut);
            } else {
                self.bump(); // mut
            }
            is_self = self.at_kw(Keyword::SelfValue);
            if !is_self {
                self.error_here("expected `self` after `&` in a parameter");
            }
        }
        if is_self {
            self.bump();
            if self.eat(TokenKind::Colon) {
                self.parse_ty();
            }
            self.builder.finish_node();
            return;
        }
        if self.at_kw(Keyword::Mut) {
            self.bump();
        }
        if self.at_ident() {
            self.bump();
        } else {
            self.error_here(&format!(
                "expected a parameter name, found {}",
                self.describe_peek()
            ));
            self.builder.finish_node();
            return;
        }
        if self.eat(TokenKind::Colon) {
            // `name: borrowed &T` — the ownership annotation is a
            // contextual word before the type, meaningful only on `extern`
            // pointer parameters (semantics validates it; `owned int` is
            // `E5009`, not a parse error).
            if self.at_word("borrowed") || self.at_word("owned") || self.at_word("out") {
                self.bump();
            }
            self.parse_ty();
        } else {
            self.error_here("expected `:` and a type after the parameter name");
        }
        self.builder.finish_node();
    }

    /// `requires <expr>` / `ensures <expr>` sequences between the return
    /// type and the body. The words are contextual identifiers, not keywords.
    fn parse_contracts(&mut self) {
        while self.at_word("requires") || self.at_word("ensures") {
            self.builder.start_node(NodeKind::Contract);
            self.bump();
            // No struct literal: the body block follows the clause.
            self.parse_expr_bp(0, false);
            self.builder.finish_node();
        }
    }

    // -- structs, enums ------------------------------------------------------

    fn parse_struct_item(&mut self) {
        self.builder.start_node(NodeKind::Struct);
        self.eat_item_prefixes();
        self.expect_kw(Keyword::Struct);
        self.expect_name("a struct name");
        self.parse_optional_generic_params();
        if self.at_kw(Keyword::Where) {
            self.parse_where_clause();
        }
        self.parse_field_list_braces();
        self.builder.finish_node();
    }

    fn parse_enum_item(&mut self) {
        self.builder.start_node(NodeKind::Enum);
        self.eat_item_prefixes();
        self.expect_kw(Keyword::Enum);
        self.expect_name("an enum name");
        self.parse_optional_generic_params();
        if self.at_kw(Keyword::Where) {
            self.parse_where_clause();
        }
        if self.eat(TokenKind::LBrace) {
            loop {
                self.bump_trivia();
                if self.at(TokenKind::RBrace) || self.at_eof() {
                    break;
                }
                let before = self.pos;
                self.parse_variant();
                if self.pos == before && !self.at_eof() {
                    self.skip_one_into_error();
                }
                if !self.eat(TokenKind::Comma) {
                    if !self.at(TokenKind::RBrace) && !self.at_eof() {
                        self.error_here("expected `,` or `}`");
                    }
                    break;
                }
            }
            self.expect(TokenKind::RBrace, "`}`");
        } else {
            self.error_here(&format!("expected `{{`, found {}", self.describe_peek()));
        }
        self.builder.finish_node();
    }

    fn parse_variant(&mut self) {
        self.builder.start_node(NodeKind::Variant);
        self.eat_item_prefixes();
        if self.at_ident() {
            self.bump();
        } else {
            self.error_here(&format!(
                "expected a variant name, found {}",
                self.describe_peek()
            ));
            self.builder.finish_node();
            return;
        }
        if self.at(TokenKind::LParen) {
            // Positional or named fields share one list shape: each entry is
            // `name: Type` or a bare `Type`.
            self.builder.start_node(NodeKind::FieldList);
            self.bump();
            loop {
                if self.at(TokenKind::RParen) || self.at_eof() {
                    break;
                }
                self.parse_field();
                if !self.eat(TokenKind::Comma) {
                    break;
                }
            }
            self.expect(TokenKind::RParen, "`)`");
            self.builder.finish_node();
        } else if self.at(TokenKind::LBrace) {
            self.parse_field_list_braces_body();
        }
        self.builder.finish_node();
    }

    /// `{ field, ... }` including the braces, as a `FieldList` child of the
    /// enclosing item/variant node.
    fn parse_field_list_braces(&mut self) {
        self.parse_field_list_braces_body();
    }

    fn parse_field_list_braces_body(&mut self) {
        self.builder.start_node(NodeKind::FieldList);
        if !self.eat(TokenKind::LBrace) {
            self.error_here(&format!("expected `{{`, found {}", self.describe_peek()));
            self.builder.finish_node();
            return;
        }
        loop {
            if self.at(TokenKind::RBrace) || self.at_eof() {
                break;
            }
            self.parse_field();
            if !self.eat(TokenKind::Comma) {
                if !self.at(TokenKind::RBrace) && !self.at_eof() {
                    self.error_here("expected `,` or `}` in the field list");
                }
                break;
            }
            if self.at(TokenKind::RBrace) {
                break;
            }
        }
        self.expect(TokenKind::RBrace, "`}`");
        self.builder.finish_node();
    }

    /// `name: Type (= expr)?`, or a bare `Type` for positional enum fields.
    fn parse_field(&mut self) {
        self.builder.start_node(NodeKind::StructField);
        self.eat_item_prefixes();
        if self.at_ident() && self.peek2_kind() == TokenKind::Colon {
            self.bump();
            self.bump();
            self.parse_ty();
        } else {
            self.parse_ty();
        }
        if self.eat(TokenKind::Eq) {
            self.parse_expr_bp(0, true);
        }
        self.builder.finish_node();
    }

    // -- traits and impls ------------------------------------------------------

    fn parse_trait_item(&mut self) {
        self.builder.start_node(NodeKind::Trait);
        self.eat_item_prefixes();
        self.expect_kw(Keyword::Trait);
        self.expect_name("a trait name");
        self.parse_optional_generic_params();
        // Optional supertrait bounds: `trait T: A + B { ... }`.
        if self.eat(TokenKind::Colon) {
            self.parse_bound();
            while self.eat(TokenKind::Plus) {
                self.parse_bound();
            }
        }
        if self.at_kw(Keyword::Where) {
            self.parse_where_clause();
        }
        if self.eat(TokenKind::LBrace) {
            loop {
                self.bump_trivia();
                if self.at(TokenKind::RBrace) || self.at_eof() {
                    break;
                }
                let before = self.pos;
                self.builder.start_node(NodeKind::TraitItem);
                let ahead = self.item_ahead();
                if ahead == Some(ItemKind::Fn) {
                    self.parse_fn_like(FnBody::Optional);
                } else if ahead == Some(ItemKind::TypeAlias) {
                    self.parse_type_alias_item(true);
                } else if ahead == Some(ItemKind::ConstItem) {
                    self.parse_const_item();
                } else if ahead.is_some_and(ItemKind::is_contextual_decl) {
                    self.parse_contextual_item();
                } else {
                    self.error_here(&format!(
                        "expected a method, found {}",
                        self.describe_peek()
                    ));
                    self.bump();
                }
                self.builder.finish_node();
                if self.pos == before && !self.at_eof() {
                    self.skip_one_into_error();
                }
            }
            self.expect(TokenKind::RBrace, "`}`");
        } else {
            self.error_here(&format!("expected `{{`, found {}", self.describe_peek()));
        }
        self.builder.finish_node();
    }

    fn parse_impl_item(&mut self) {
        self.builder.start_node(NodeKind::Impl);
        self.eat_item_prefixes();
        self.expect_kw(Keyword::Impl);
        self.parse_optional_generic_params();
        self.parse_ty();
        if self.eat_kw(Keyword::For) {
            self.parse_ty();
        }
        if self.at_kw(Keyword::Where) {
            self.parse_where_clause();
        }
        if self.eat(TokenKind::LBrace) {
            loop {
                self.bump_trivia();
                if self.at(TokenKind::RBrace) || self.at_eof() {
                    break;
                }
                let before = self.pos;
                match self.item_ahead() {
                    Some(ItemKind::Fn) => self.parse_fn_like(FnBody::Required),
                    Some(ItemKind::TypeAlias) => self.parse_type_alias_item(false),
                    Some(ItemKind::ConstItem) => self.parse_const_item(),
                    Some(kind) if kind.is_contextual_decl() => self.parse_contextual_item(),
                    _ => {
                        self.error_here(&format!(
                            "expected a method, found {}",
                            self.describe_peek()
                        ));
                        self.bump();
                    }
                }
                if self.pos == before && !self.at_eof() && !self.at(TokenKind::RBrace) {
                    self.skip_one_into_error();
                }
            }
            self.expect(TokenKind::RBrace, "`}`");
        } else {
            self.error_here(&format!("expected `{{`, found {}", self.describe_peek()));
        }
        self.builder.finish_node();
    }

    // -- aliases, modules, imports, constants -----------------------------------

    fn parse_type_alias_item(&mut self, allow_bare: bool) {
        self.builder.start_node(NodeKind::TypeAlias);
        self.eat_item_prefixes();
        self.expect_kw(Keyword::Type);
        self.expect_name("a type name");
        self.parse_optional_generic_params();
        // A bare `type Item;` declares a required associated type; only
        // trait bodies may use it.
        if allow_bare && self.at(TokenKind::Semi) {
            self.bump();
            self.builder.finish_node();
            return;
        }
        self.expect(TokenKind::Eq, "`=`");
        self.parse_ty();
        if self.at_kw(Keyword::Where) {
            self.builder.start_node(NodeKind::WhereClause);
            self.bump();
            self.parse_expr_bp(0, true);
            self.builder.finish_node();
        }
        self.expect(TokenKind::Semi, "`;`");
        self.builder.finish_node();
    }

    fn parse_mod_item(&mut self) {
        self.builder.start_node(NodeKind::Mod);
        self.eat_item_prefixes();
        self.expect_kw(Keyword::Mod);
        self.expect_name("a module name");
        if self.eat(TokenKind::Semi) {
            // `mod name;` — the body lives in another file.
        } else if self.eat(TokenKind::LBrace) {
            loop {
                self.bump_trivia();
                if self.at(TokenKind::RBrace) || self.at_eof() {
                    break;
                }
                let before = self.pos;
                self.parse_item();
                if self.pos == before && !self.at_eof() {
                    self.skip_one_into_error();
                }
            }
            self.expect(TokenKind::RBrace, "`}`");
        } else {
            self.error_here(&format!(
                "expected `;` or `{{`, found {}",
                self.describe_peek()
            ));
        }
        self.builder.finish_node();
    }

    fn parse_import_item(&mut self) {
        self.builder.start_node(NodeKind::Import);
        self.eat_item_prefixes();
        self.expect_kw(Keyword::Import);
        self.parse_path_inner(false);
        if self.at(TokenKind::ColonColon) && self.peek_nth(1).kind == TokenKind::LBrace {
            self.bump();
            self.builder.start_node(NodeKind::ImportTree);
            self.bump(); // {
            loop {
                if self.at(TokenKind::RBrace) || self.at_eof() {
                    break;
                }
                if self.at_ident()
                    || self.at_kw(Keyword::SelfValue)
                    || self.at_kw(Keyword::SelfType)
                {
                    self.bump();
                    if self.at(TokenKind::ColonColon) && self.peek_nth(1).kind == TokenKind::LBrace
                    {
                        // Nested tree `a::{b, c}` — flattened into this one;
                        // nesting is semantics' concern, not syntax's.
                        self.bump();
                        self.bump();
                        loop {
                            if self.at(TokenKind::RBrace) || self.at_eof() {
                                break;
                            }
                            if !self.at_ident() {
                                self.error_here(&format!(
                                    "expected a name in the import list, found {}",
                                    self.describe_peek()
                                ));
                            }
                            self.bump();
                            if !self.eat(TokenKind::Comma) {
                                break;
                            }
                        }
                        self.expect(TokenKind::RBrace, "`}`");
                    }
                } else {
                    self.error_here(&format!(
                        "expected a name in the import list, found {}",
                        self.describe_peek()
                    ));
                    self.bump();
                }
                // `as` aliases are not in the design grammar; accept and
                // keep the tokens so nothing is lost.
                if self.eat_kw(Keyword::As) && self.at_ident() {
                    self.bump();
                }
                if !self.eat(TokenKind::Comma) {
                    break;
                }
            }
            self.expect(TokenKind::RBrace, "`}`");
            self.builder.finish_node();
        }
        self.expect(TokenKind::Semi, "`;`");
        self.builder.finish_node();
    }

    fn parse_const_item(&mut self) {
        self.builder.start_node(NodeKind::ConstItem);
        self.eat_item_prefixes();
        self.expect_kw(Keyword::Const);
        self.expect_name("a constant name");
        if self.eat(TokenKind::Colon) {
            self.parse_ty();
        }
        if self.eat(TokenKind::Eq) {
            self.parse_expr_bp(0, true);
        } else {
            self.error_here(&format!(
                "expected `=` and a value, found {}",
                self.describe_peek()
            ));
        }
        self.expect(TokenKind::Semi, "`;`");
        self.builder.finish_node();
    }

    fn expect_name(&mut self, what: &str) {
        if self.at_ident()
            || self.at_kw(Keyword::SelfType)
            || matches!(self.peek_kind(), TokenKind::Primitive(_))
        {
            self.bump();
        } else {
            self.error_here(&format!("expected {what}, found {}", self.describe_peek()));
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ItemKind {
    Fn,
    Struct,
    Enum,
    Trait,
    Impl,
    TypeAlias,
    Mod,
    Import,
    ConstItem,
    ExternBlock,
    Service,
    Layer,
    Bundle,
    Test,
}

impl ItemKind {
    fn is_contextual_decl(self) -> bool {
        matches!(self, Self::Service | Self::Layer | Self::Bundle | Self::Test)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FnBody {
    Required,
    Optional,
    /// Inside `extern "C" { ... }`: `fn name(...) -> T;` only.
    External,
}
