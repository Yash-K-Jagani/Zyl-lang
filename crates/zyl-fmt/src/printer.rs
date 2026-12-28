//! The canonical printer.
//!
//! Printing is a walk over the lossless tree. Whitespace trivia is dropped
//! and regenerated from the layout rules; comments are kept, each on its own
//! line except block comments, which stay inline. Every other token is
//! emitted exactly once, so `parse(format(x))` has the same node shape as
//! `parse(x)` — the property the round-trip tests assert. Formatting a
//! second time yields the same bytes because every decision (spacing,
//! inline vs expanded lists) is a pure function of the tree.

use zyl_common::Span;
use zyl_lexer::{Keyword, TokenKind};

use zyl_parser::{Element, NodeId, NodeKind, Tree};

use crate::layout::{FormatOptions, is_binary_op, is_word};

pub struct Printer<'a> {
    tree: &'a Tree,
    source: &'a str,
    options: FormatOptions,
}

pub fn print_tree(tree: &Tree, source: &str, options: FormatOptions) -> String {
    Printer {
        tree,
        source,
        options,
    }
    .print_node(tree.root(), 0, false)
}

impl<'a> Printer<'a> {
    fn print_node(&self, id: NodeId, indent: usize, inline: bool) -> String {
        match self.tree.kind(id) {
            NodeKind::SourceFile => self.print_source_file(id),
            NodeKind::Block => self.print_block(id, indent, inline),
            NodeKind::FieldList => self.print_field_list(id, indent, inline),
            NodeKind::Enum => self.print_enum(id, indent, inline),
            NodeKind::Trait => {
                self.print_brace_body_prefix(id, indent, inline, NodeKind::TraitItem, false)
            }
            NodeKind::Impl => self.print_impl(id, indent, inline),
            // `mod name;` (file module) has no brace body; routing it
            // through the brace-body printer emitted a stray `{}`.
            NodeKind::Mod if self.has_direct_token(id, TokenKind::LBrace) => {
                self.print_brace_body_prefix(id, indent, inline, NodeKind::Fn, true)
            }
            NodeKind::Match => self.print_match(id, indent, inline),
            NodeKind::Call => self.print_call(id, indent, inline),
            NodeKind::StructLiteral => self.print_struct_literal(id, indent, inline),
            // New service declarations are brace-bodied item lists; ops,
            // fields, and layer ops print through the generic walker.
            NodeKind::ServiceDecl | NodeKind::LayerDecl => {
                self.print_declaration_body(id, indent, inline)
            }
            NodeKind::ServiceOp | NodeKind::LayerField | NodeKind::LayerOp => {
                self.print_generic(id, indent, inline)
            }
            NodeKind::BundleDecl => self.print_bundle_decl(id, indent, inline),
            NodeKind::TestDecl => self.print_generic(id, indent, inline),
            NodeKind::NeedsClause => self.print_needs_clause(id, indent, inline),
            NodeKind::ProvideExpr => self.print_provide_expr(id, indent, inline),
            NodeKind::ProvideEntry => self.print_provide_entry(id, indent, inline),
            NodeKind::ParamList => self.print_param_list(id, indent, inline),
            NodeKind::GenericArgs => self.print_angle_list(id, indent, inline, TokenKind::Lt),
            NodeKind::GenericParams => self.print_angle_list(id, indent, inline, TokenKind::Lt),
            NodeKind::Tuple => {
                let members = self.child_nodes(id);
                self.print_list(id, indent, inline, "(", ")", &members, false, false, ", ")
            }
            NodeKind::Array => {
                if self.has_direct_token(id, TokenKind::Semi) {
                    // `[value; count]` repeat form: keep the generic shape.
                    self.print_generic(id, indent, inline)
                } else {
                    let members = self.child_nodes(id);
                    self.print_list(id, indent, inline, "[", "]", &members, false, false, ", ")
                }
            }
            _ => self.print_generic(id, indent, inline),
        }
    }

    // -- generic sequence ----------------------------------------------------

    /// Print a node's children in order with canonical spacing. Used for
    /// most constructs and for the prefix of items whose bodies are handled
    /// specially.
    fn print_generic(&self, id: NodeId, indent: usize, inline: bool) -> String {
        self.print_elements(self.tree.children(id), self.tree.kind(id), indent, inline)
    }

    fn print_elements(
        &self,
        elements: &[Element],
        parent: NodeKind,
        indent: usize,
        inline: bool,
    ) -> String {
        let mut out = String::new();
        let mut prev: Option<TokenKind> = None;
        for element in elements {
            match *element {
                Element::Token(token_id) => {
                    let token = self.tree.token(token_id);
                    if token.kind == TokenKind::Whitespace || token.kind == TokenKind::Eof {
                        continue;
                    }
                    let text = token.text(self.source);
                    if token.kind.is_comment() {
                        if let Some(prev_kind) = prev
                            && self.needs_space(prev_kind, token.kind, parent, None)
                        {
                            out.push(' ');
                        }
                        out.push_str(text.trim_end());
                        if (token.kind == TokenKind::LineComment
                            || token.kind == TokenKind::DocComment)
                            && !inline
                            && !out.ends_with('\n')
                        {
                            out.push('\n');
                            out.push_str(&self.options.indent_str(indent));
                            prev = None;
                            continue;
                        }
                        prev = Some(token.kind);
                        continue;
                    }
                    if let Some(prev_kind) = prev
                        && self.needs_space(prev_kind, token.kind, parent, None)
                    {
                        out.push(' ');
                    }
                    out.push_str(text);
                    prev = Some(token.kind);
                }
                Element::Node(child) => {
                    let text = self.print_node(child, indent, inline);
                    if text.is_empty() {
                        continue;
                    }
                    if let (Some(prev_kind), Some(first_kind)) =
                        (prev, self.first_significant_kind(child))
                        && self.needs_space(
                            prev_kind,
                            first_kind,
                            parent,
                            Some(self.tree.kind(child)),
                        )
                    {
                        out.push(' ');
                    }
                    out.push_str(&text);
                    if let Some(last) = self.last_significant_kind(child) {
                        prev = Some(last);
                    }
                }
            }
        }
        out.trim_end().to_string()
    }

    fn needs_space(
        &self,
        prev: TokenKind,
        cur: TokenKind,
        parent: NodeKind,
        cur_node: Option<NodeKind>,
    ) -> bool {
        // Interpolation chunks hug their expressions: `"a${x}b"`.
        if parent == NodeKind::InterpolatedString {
            return false;
        }
        // Attachments: `(...)`, `<...>` hug the preceding name.
        if matches!(
            cur_node,
            Some(NodeKind::ParamList | NodeKind::GenericArgs | NodeKind::GenericParams)
        ) {
            return false;
        }
        // Nothing before these.
        if matches!(
            cur,
            TokenKind::Comma
                | TokenKind::Semi
                | TokenKind::RParen
                | TokenKind::RBracket
                | TokenKind::ColonColon
                | TokenKind::Dot
                | TokenKind::Question
                | TokenKind::Colon
        ) {
            return false;
        }
        // Nothing after these.
        if matches!(
            prev,
            TokenKind::LParen | TokenKind::LBracket | TokenKind::Dot | TokenKind::ColonColon
        ) {
            return false;
        }
        // Borrows hug: `&x`, `&mut x`, `&[T]`, `&dyn T`. In a `Binary` node
        // `&` is the bitwise operator and takes spaces like any infix.
        if prev == TokenKind::Amp
            && matches!(
                parent,
                NodeKind::Unary | NodeKind::Param | NodeKind::RefType | NodeKind::Pattern
            )
        {
            return false;
        }
        // Raw pointers hug the qualifier: `*const u8`, `*mut u8`.
        if parent == NodeKind::RefType && prev == TokenKind::Star {
            return false;
        }
        // Closure bars hug the parameters: `|x| body`.
        if parent == NodeKind::Closure && (cur == TokenKind::Pipe || prev == TokenKind::Pipe) {
            return false;
        }
        // Ranges are tight: `1..10`, `1..=9`.
        if matches!(parent, NodeKind::Range | NodeKind::RangePattern)
            && (matches!(cur, TokenKind::DotDot | TokenKind::DotDotEq)
                || matches!(prev, TokenKind::DotDot | TokenKind::DotDotEq))
        {
            return false;
        }
        // Binding patterns space the `@`: `p @ 1..=9`.
        if parent == NodeKind::BindingPattern && (prev == TokenKind::At || cur == TokenKind::At) {
            return true;
        }
        // Index brackets hug: `a[i]`.
        if parent == NodeKind::Index && cur == TokenKind::LBracket {
            return false;
        }
        // Unary operators hug their operand: `-x`, `!x`, `*p`.
        if parent == NodeKind::Unary
            && matches!(
                prev,
                TokenKind::Minus | TokenKind::Bang | TokenKind::Star | TokenKind::Tilde
            )
        {
            return false;
        }
        if prev == TokenKind::Colon {
            return true;
        }
        if prev == TokenKind::Comma || prev == TokenKind::Semi {
            return true;
        }
        if is_binary_op(cur) || is_binary_op(prev) {
            return true;
        }
        if cur == TokenKind::LBracket
            && (is_word(prev)
                || matches!(
                    prev,
                    TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace
                ))
        {
            return false;
        }
        if cur == TokenKind::LParen && is_word(prev) {
            return false;
        }
        if is_word(prev) && is_word(cur) {
            return true;
        }
        if matches!(
            prev,
            TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace
        ) {
            return true;
        }
        // After `@` no space; after `#` (attributes in other tools) none.
        if matches!(prev, TokenKind::At | TokenKind::Hash) {
            return false;
        }
        true
    }

    // -- whole file -----------------------------------------------------------

    fn print_source_file(&self, id: NodeId) -> String {
        #[derive(Clone, Copy, PartialEq)]
        enum Class {
            Attribute,
            Comment,
            Other,
        }
        let mut blocks: Vec<(Class, String)> = Vec::new();
        for element in self.tree.children(id) {
            match *element {
                Element::Token(token_id) => {
                    let token = self.tree.token(token_id);
                    if token.kind == TokenKind::Whitespace || token.kind == TokenKind::Eof {
                        continue;
                    }
                    let class = if token.kind.is_comment() {
                        Class::Comment
                    } else {
                        Class::Other
                    };
                    blocks.push((class, token.text(self.source).trim_end().to_string()));
                }
                Element::Node(child) => {
                    let text = self.print_node(child, 0, false);
                    if text.trim().is_empty() {
                        continue;
                    }
                    let class = if self.tree.kind(child) == NodeKind::Attribute {
                        Class::Attribute
                    } else {
                        Class::Other
                    };
                    blocks.push((class, text));
                }
            }
        }
        if blocks.is_empty() {
            return String::new();
        }
        let mut out = String::new();
        for (index, (class, text)) in blocks.iter().enumerate() {
            if index > 0 {
                let prev = blocks[index - 1].0;
                if prev == Class::Attribute || *class == Class::Comment || prev == Class::Comment {
                    out.push('\n');
                } else {
                    out.push_str("\n\n");
                }
            }
            out.push_str(text);
        }
        out.push('\n');
        out
    }

    // -- blocks -----------------------------------------------------------------

    fn print_block(&self, id: NodeId, indent: usize, inline: bool) -> String {
        let members = self.significant_elements(id);
        // Drop the braces themselves.
        let inner: Vec<Element> = members
            .into_iter()
            .filter(|element| match *element {
                Element::Token(t) => !matches!(
                    self.tree.token(t).kind,
                    TokenKind::LBrace | TokenKind::RBrace
                ),
                Element::Node(_) => true,
            })
            .collect();
        if inner.is_empty() {
            return "{}".to_string();
        }
        if inline {
            let parts: Vec<String> = inner
                .iter()
                .map(|element| self.print_element_inline(*element, indent))
                .filter(|text| !text.trim().is_empty())
                .collect();
            return format!("{{ {} }}", parts.join(" "));
        }
        let mut out = String::from("{\n");
        for element in &inner {
            let text = self.print_element_expanded(*element, indent + 1);
            if text.trim().is_empty() {
                continue;
            }
            out.push_str(&self.options.indent_str(indent + 1));
            out.push_str(&text);
            out.push('\n');
        }
        out.push_str(&self.options.indent_str(indent));
        out.push('}');
        out
    }

    fn print_element_inline(&self, element: Element, indent: usize) -> String {
        match element {
            Element::Token(t) => self.tree.token(t).text(self.source).trim().to_string(),
            Element::Node(n) => self.print_node(n, indent, true),
        }
    }

    fn print_element_expanded(&self, element: Element, indent: usize) -> String {
        match element {
            Element::Token(t) => self.tree.token(t).text(self.source).trim_end().to_string(),
            Element::Node(n) => self.print_node(n, indent, false),
        }
    }

    // -- bracketed lists ----------------------------------------------------------

    /// Members of a list node, by child-node id, in order.
    fn child_nodes(&self, id: NodeId) -> Vec<NodeId> {
        self.tree.child_nodes(id).collect()
    }

    fn has_direct_token(&self, id: NodeId, kind: TokenKind) -> bool {
        self.tree
            .children(id)
            .iter()
            .any(|element| matches!(element, Element::Token(t) if self.tree.token(*t).kind == kind))
    }

    /// Print `open member, member close`, inline when it fits or when the
    /// caller asks for inline, expanded one-per-line otherwise.
    #[allow(clippy::too_many_arguments)]
    fn print_list(
        &self,
        owner: NodeId,
        indent: usize,
        inline: bool,
        open: &str,
        close: &str,
        members: &[NodeId],
        trailing_comma_expanded: bool,
        space_inside: bool,
        inline_sep: &str,
    ) -> String {
        if members.is_empty() {
            return format!("{open}{close}");
        }
        let inline_parts: Vec<String> = members
            .iter()
            .map(|member| self.print_node(*member, indent, true))
            .collect();
        let joined = inline_parts.join(inline_sep);
        let inline_text = if space_inside {
            format!("{open} {joined} {close}")
        } else {
            format!("{open}{joined}{close}")
        };
        let fits = self.options.fits(indent, inline_text.len());
        if inline || (fits && !self.has_line_comment(owner)) {
            return inline_text;
        }
        let mut out = String::from(open);
        out.push('\n');
        for member in members {
            out.push_str(&self.options.indent_str(indent + 1));
            out.push_str(&self.print_node(*member, indent + 1, false));
            if trailing_comma_expanded {
                out.push(',');
            }
            out.push('\n');
        }
        out.push_str(&self.options.indent_str(indent));
        out.push_str(close);
        out
    }

    fn print_field_list(&self, id: NodeId, indent: usize, inline: bool) -> String {
        let members: Vec<NodeId> = self
            .child_nodes(id)
            .into_iter()
            .filter(|c| self.tree.kind(*c) == NodeKind::StructField)
            .collect();
        let (open, close, space_inside) = if self.has_direct_token(id, TokenKind::LParen) {
            ("(", ")", false)
        } else {
            ("{", "}", true)
        };
        self.print_list(
            id,
            indent,
            inline,
            open,
            close,
            &members,
            true,
            space_inside,
            ", ",
        )
    }

    fn print_angle_list(
        &self,
        id: NodeId,
        indent: usize,
        inline: bool,
        _open_kind: TokenKind,
    ) -> String {
        let members = self.child_nodes(id);
        self.print_list(id, indent, inline, "<", ">", &members, false, false, ", ")
    }

    fn print_param_list(&self, id: NodeId, indent: usize, inline: bool) -> String {
        let members: Vec<NodeId> = self
            .child_nodes(id)
            .into_iter()
            .filter(|c| self.tree.kind(*c) == NodeKind::Param)
            .collect();
        if self.has_direct_token(id, TokenKind::LParen) {
            self.print_list(id, indent, inline, "(", ")", &members, true, false, ", ")
        } else {
            // Closure parameters: printed between the bars by the Closure's
            // generic walk, joined here.
            let parts: Vec<String> = members
                .iter()
                .map(|m| self.print_node(*m, indent, inline))
                .collect();
            parts.join(", ")
        }
    }

    fn print_call(&self, id: NodeId, indent: usize, inline: bool) -> String {
        let members = self.child_nodes(id);
        let Some((callee, args)) = members.split_first() else {
            return self.print_generic(id, indent, inline);
        };
        let callee_text = self.print_node(*callee, indent, inline);
        let args_text = self.print_list(id, indent, inline, "(", ")", args, true, false, ", ");
        format!("{callee_text}{args_text}")
    }

    fn print_struct_literal(&self, id: NodeId, indent: usize, inline: bool) -> String {
        // First child node is the path; the rest are fields or a `..spread`.
        let mut members: Vec<String> = Vec::new();
        let mut members_inline: Vec<String> = Vec::new();
        let mut path_text: Option<String> = None;
        let mut expand_next_with_spread = false;
        for element in self.tree.children(id) {
            match *element {
                Element::Node(child) => {
                    if path_text.is_none() && self.tree.kind(child) == NodeKind::PathExpr {
                        path_text = Some(self.print_node(child, indent, inline));
                        continue;
                    }
                    let prefix = if expand_next_with_spread { ".." } else { "" };
                    expand_next_with_spread = false;
                    members_inline
                        .push(format!("{prefix}{}", self.print_node(child, indent, true)));
                    members.push(format!(
                        "{prefix}{}",
                        self.print_node(child, indent + 1, false)
                    ));
                }
                Element::Token(t) => {
                    if self.tree.token(t).kind == TokenKind::DotDot {
                        expand_next_with_spread = true;
                    }
                }
            }
        }
        let Some(path_text) = path_text else {
            return self.print_generic(id, indent, inline);
        };
        if members_inline.is_empty() {
            return format!("{path_text} {{}}");
        }
        let inline_text = format!("{path_text} {{ {} }}", members_inline.join(", "));
        let fits = self.options.fits(indent, inline_text.len());
        if inline || (fits && !self.has_line_comment(id)) {
            return inline_text;
        }
        let mut out = format!("{path_text} {{\n");
        for member in &members {
            out.push_str(&self.options.indent_str(indent + 1));
            out.push_str(member);
            out.push_str(",\n");
        }
        out.push_str(&self.options.indent_str(indent));
        out.push('}');
        out
    }

    // -- brace bodies: enum / trait / impl / mod -----------------------------------

    /// Elements of `id` before its opening `{` token.
    fn elements_before_lbrace(&self, id: NodeId) -> Vec<Element> {
        let mut out = Vec::new();
        for element in self.tree.children(id) {
            if matches!(element, Element::Token(t) if self.tree.token(*t).kind == TokenKind::LBrace)
            {
                break;
            }
            out.push(*element);
        }
        out
    }

    /// Child nodes after the first `{` token.
    fn members_after_lbrace(&self, id: NodeId) -> Vec<NodeId> {
        let mut seen = false;
        let mut out = Vec::new();
        for element in self.tree.children(id) {
            match *element {
                Element::Token(t) if self.tree.token(t).kind == TokenKind::LBrace => {
                    seen = true;
                }
                Element::Node(child) if seen => out.push(child),
                _ => {}
            }
        }
        out
    }

    fn print_brace_body_prefix(
        &self,
        id: NodeId,
        indent: usize,
        inline: bool,
        member_kind: NodeKind,
        after_lbrace: bool,
    ) -> String {
        let prefix = self.print_elements(
            &self.elements_before_lbrace(id),
            self.tree.kind(id),
            indent,
            inline,
        );
        let members: Vec<NodeId> = if after_lbrace {
            self.members_after_lbrace(id)
        } else {
            self.child_nodes(id)
                .into_iter()
                .filter(|c| self.tree.kind(*c) == member_kind)
                .collect()
        };
        let body = self.print_list(id, indent, inline, "{", "}", &members, false, true, " ");
        if prefix.is_empty() {
            body
        } else {
            format!("{prefix} {body}")
        }
    }

    fn print_enum(&self, id: NodeId, indent: usize, inline: bool) -> String {
        let prefix = self.print_elements(
            &self.elements_before_lbrace(id),
            NodeKind::Enum,
            indent,
            inline,
        );
        let members: Vec<NodeId> = self
            .child_nodes(id)
            .into_iter()
            .filter(|c| self.tree.kind(*c) == NodeKind::Variant)
            .collect();
        let body = self.print_list(id, indent, inline, "{", "}", &members, true, true, ", ");
        if prefix.is_empty() {
            body
        } else {
            format!("{prefix} {body}")
        }
    }

    fn print_impl(&self, id: NodeId, indent: usize, inline: bool) -> String {
        let prefix = self.print_elements(
            &self.elements_before_lbrace(id),
            NodeKind::Impl,
            indent,
            inline,
        );
        let members = self.members_after_lbrace(id);
        let body = self.print_list(id, indent, inline, "{", "}", &members, false, true, " ");
        if prefix.is_empty() {
            body
        } else {
            format!("{prefix} {body}")
        }
    }

    fn print_match(&self, id: NodeId, indent: usize, inline: bool) -> String {
        let prefix = self.print_elements(
            &self.elements_before_lbrace(id),
            NodeKind::Match,
            indent,
            inline,
        );
        let members: Vec<NodeId> = self
            .child_nodes(id)
            .into_iter()
            .filter(|c| self.tree.kind(*c) == NodeKind::MatchArm)
            .collect();
        if members.is_empty() {
            return format!("{prefix} {{}}");
        }
        if inline {
            let parts: Vec<String> = members
                .iter()
                .map(|m| self.print_node(*m, indent, true))
                .collect();
            return format!("{prefix} {{ {} }}", parts.join(", "));
        }
        let mut out = format!("{prefix} {{\n");
        for member in &members {
            out.push_str(&self.options.indent_str(indent + 1));
            // The arm's own trailing comma (when the source had one) is
            // re-emitted canonically below, exactly once.
            let text = self.print_node(*member, indent + 1, false);
            out.push_str(text.strip_suffix(',').unwrap_or(&text));
            out.push_str(",\n");
        }
        out.push_str(&self.options.indent_str(indent));
        out.push('}');
        out
    }

    // -- service declarations and provider expressions -------------------------------

    fn direct_token_index(
        &self,
        children: &[Element],
        kind: TokenKind,
        from_end: bool,
    ) -> Option<usize> {
        let matches = |element: &Element| matches!(*element, Element::Token(t) if self.tree.token(t).kind == kind);
        if from_end {
            children.iter().rposition(matches)
        } else {
            children.iter().position(matches)
        }
    }

    /// Print a delimited sequence (`{ ... }`, `( ... )`) from its inner
    /// elements. Every token, including commas and comments, is emitted
    /// exactly once so the tree shape and token stream are preserved.
    #[allow(clippy::too_many_arguments)]
    fn print_delimited_elements(
        &self,
        inner: &[Element],
        parent: NodeKind,
        indent: usize,
        inline: bool,
        open: &str,
        close: &str,
        space_inside: bool,
        break_after_nodes: bool,
        break_on_comma: bool,
        force_expand: bool,
    ) -> String {
        let has_content = inner.iter().any(|element| match *element {
            Element::Node(_) => true,
            Element::Token(t) => {
                let kind = self.tree.token(t).kind;
                kind != TokenKind::Whitespace && kind != TokenKind::Eof
            }
        });
        if !has_content {
            return format!("{open}{close}");
        }
        let inline_inner = self.print_elements(inner, parent, indent, true);
        let inline_text = if space_inside {
            format!("{open} {inline_inner} {close}")
        } else {
            format!("{open}{inline_inner}{close}")
        };
        let fits = self.options.fits(indent, inline_text.len());
        if inline || (!force_expand && fits) {
            return inline_text;
        }
        let body =
            self.print_expanded_elements(inner, parent, indent, break_after_nodes, break_on_comma);
        format!("{open}\n{body}{}{close}", self.options.indent_str(indent))
    }

    fn print_expanded_elements(
        &self,
        inner: &[Element],
        parent: NodeKind,
        indent: usize,
        break_after_nodes: bool,
        break_on_comma: bool,
    ) -> String {
        let child_indent = indent + 1;
        let mut out = String::new();
        let mut line = String::new();
        let mut prev: Option<TokenKind> = None;
        for element in inner {
            match *element {
                Element::Token(t) => {
                    let token = self.tree.token(t);
                    let kind = token.kind;
                    if kind == TokenKind::Whitespace || kind == TokenKind::Eof {
                        continue;
                    }
                    let text = token.text(self.source);
                    if kind.is_comment() {
                        if line.is_empty() {
                            line.push_str(&self.options.indent_str(child_indent));
                        } else if let Some(prev_kind) = prev
                            && self.needs_space(prev_kind, kind, parent, None)
                        {
                            line.push(' ');
                        }
                        line.push_str(text.trim_end());
                        if matches!(kind, TokenKind::LineComment | TokenKind::DocComment) {
                            out.push_str(line.trim_end());
                            out.push('\n');
                            line.clear();
                            prev = None;
                        } else {
                            prev = Some(kind);
                        }
                        continue;
                    }
                    if line.is_empty() {
                        line.push_str(&self.options.indent_str(child_indent));
                    }
                    if let Some(prev_kind) = prev
                        && self.needs_space(prev_kind, kind, parent, None)
                    {
                        line.push(' ');
                    }
                    line.push_str(text);
                    prev = Some(kind);
                    if break_on_comma && kind == TokenKind::Comma {
                        out.push_str(line.trim_end());
                        out.push('\n');
                        line.clear();
                        prev = None;
                    }
                }
                Element::Node(child) => {
                    let text = self.print_node(child, child_indent, false);
                    if text.is_empty() {
                        continue;
                    }
                    if line.is_empty() {
                        line.push_str(&self.options.indent_str(child_indent));
                    } else if let Some(prev_kind) = prev
                        && let Some(first_kind) = self.first_significant_kind(child)
                        && self.needs_space(
                            prev_kind,
                            first_kind,
                            parent,
                            Some(self.tree.kind(child)),
                        )
                    {
                        line.push(' ');
                    }
                    line.push_str(&text);
                    if let Some(last_kind) = self.last_significant_kind(child) {
                        prev = Some(last_kind);
                    }
                    if break_after_nodes {
                        out.push_str(line.trim_end());
                        out.push('\n');
                        line.clear();
                        prev = None;
                    }
                }
            }
        }
        if !line.is_empty() {
            out.push_str(line.trim_end());
            out.push('\n');
        }
        out
    }

    fn last_token_kind_including_comments(&self, elements: &[Element]) -> Option<TokenKind> {
        for element in elements.iter().rev() {
            match *element {
                Element::Token(t) => {
                    let kind = self.tree.token(t).kind;
                    if kind != TokenKind::Whitespace && kind != TokenKind::Eof {
                        return Some(kind);
                    }
                }
                Element::Node(child) => {
                    if let Some(kind) =
                        self.last_token_kind_including_comments(self.tree.children(child))
                    {
                        return Some(kind);
                    }
                }
            }
        }
        None
    }

    fn join_prefix_and_body(
        &self,
        prefix: &str,
        prefix_elements: &[Element],
        body: String,
        indent: usize,
    ) -> String {
        if prefix.is_empty() {
            return body;
        }
        if matches!(
            self.last_token_kind_including_comments(prefix_elements),
            Some(TokenKind::LineComment | TokenKind::DocComment)
        ) {
            format!("{prefix}\n{}{body}", self.options.indent_str(indent))
        } else {
            format!("{prefix} {body}")
        }
    }

    /// `service`/`layer` declarations own their braces and member nodes
    /// directly. Print the header, then the body as an item list.
    fn print_declaration_body(&self, id: NodeId, indent: usize, inline: bool) -> String {
        let children = self.tree.children(id);
        let Some(open) = self.direct_token_index(children, TokenKind::LBrace, false) else {
            return self.print_generic(id, indent, inline);
        };
        let Some(close) = self.direct_token_index(children, TokenKind::RBrace, true) else {
            return self.print_generic(id, indent, inline);
        };
        if close <= open {
            return self.print_generic(id, indent, inline);
        }
        let parent = self.tree.kind(id);
        let prefix = self.print_elements(&children[..open], parent, indent, inline);
        let inner = &children[open + 1..close];
        let suffix = &children[close + 1..];
        let body = self.print_delimited_elements(
            inner,
            parent,
            indent,
            inline,
            "{",
            "}",
            true,
            true,
            false,
            self.has_line_comment(id),
        );
        let mut out = self.join_prefix_and_body(&prefix, &children[..open], body, indent);
        if !suffix.is_empty() {
            let suffix_text = self.print_elements(suffix, parent, indent, inline);
            out.push_str(&suffix_text);
        }
        out
    }

    fn print_bundle_decl(&self, id: NodeId, indent: usize, inline: bool) -> String {
        let children = self.tree.children(id);
        let Some(open) = self.direct_token_index(children, TokenKind::LBrace, false) else {
            return self.print_generic(id, indent, inline);
        };
        let Some(close) = self.direct_token_index(children, TokenKind::RBrace, true) else {
            return self.print_generic(id, indent, inline);
        };
        if close <= open {
            return self.print_generic(id, indent, inline);
        }
        let parent = self.tree.kind(id);
        let prefix = self.print_elements(&children[..open], parent, indent, inline);
        let inner = &children[open + 1..close];
        let suffix = &children[close + 1..];
        let body = self.print_delimited_elements(
            inner,
            parent,
            indent,
            inline,
            "{",
            "}",
            true,
            false,
            true,
            self.elements_have_line_comment(inner),
        );
        let head = self.join_prefix_and_body(&prefix, &children[..open], body, indent);
        let suffix_text = if suffix.is_empty() {
            String::new()
        } else {
            self.print_elements(suffix, parent, indent, inline)
        };
        format!("{head}{suffix_text}")
    }

    fn print_needs_clause(&self, id: NodeId, indent: usize, inline: bool) -> String {
        let children = self.tree.children(id);
        let Some(open) = self.direct_token_index(children, TokenKind::LBrace, false) else {
            return self.print_generic(id, indent, inline);
        };
        let Some(close) = self.direct_token_index(children, TokenKind::RBrace, true) else {
            return self.print_generic(id, indent, inline);
        };
        if close <= open {
            return self.print_generic(id, indent, inline);
        }
        let parent = self.tree.kind(id);
        let prefix = self.print_elements(&children[..open], parent, indent, inline);
        let inner = &children[open + 1..close];
        let suffix = &children[close + 1..];
        let body = self.print_delimited_elements(
            inner,
            parent,
            indent,
            inline,
            "{",
            "}",
            true,
            false,
            true,
            self.elements_have_line_comment(inner),
        );
        let head = self.join_prefix_and_body(&prefix, &children[..open], body, indent);
        let suffix_text = if suffix.is_empty() {
            String::new()
        } else {
            self.print_elements(suffix, parent, indent, inline)
        };
        format!("{head}{suffix_text}")
    }

    fn print_provide_expr(&self, id: NodeId, indent: usize, inline: bool) -> String {
        let children = self.tree.children(id);
        let Some(open) = self.direct_token_index(children, TokenKind::LBrace, false) else {
            return self.print_generic(id, indent, inline);
        };
        let Some(close) =
            children
                .iter()
                .enumerate()
                .skip(open + 1)
                .find_map(|(index, element)| {
                    matches!(*element, Element::Token(t)
                    if self.tree.token(t).kind == TokenKind::RBrace)
                    .then_some(index)
                })
        else {
            return self.print_generic(id, indent, inline);
        };
        let parent = self.tree.kind(id);
        let prefix = self.print_elements(&children[..open], parent, indent, inline);
        let inner = &children[open + 1..close];
        let suffix = &children[close + 1..];
        let body = self.print_delimited_elements(
            inner,
            parent,
            indent,
            inline,
            "{",
            "}",
            true,
            false,
            true,
            self.elements_have_line_comment(inner),
        );
        let mut out = self.join_prefix_and_body(&prefix, &children[..open], body, indent);
        if !suffix.is_empty() {
            let suffix_text = self.print_elements(suffix, parent, indent, inline);
            if !suffix_text.is_empty() {
                out.push(' ');
                out.push_str(&suffix_text);
            }
        }
        out
    }

    fn print_provide_entry(&self, id: NodeId, indent: usize, inline: bool) -> String {
        let children = self.tree.children(id);
        let Some(open) = self.direct_token_index(children, TokenKind::LParen, false) else {
            return self.print_generic(id, indent, inline);
        };
        let Some(close) = self.direct_token_index(children, TokenKind::RParen, true) else {
            return self.print_generic(id, indent, inline);
        };
        if close <= open {
            return self.print_generic(id, indent, inline);
        }
        let parent = self.tree.kind(id);
        let prefix = self.print_elements(&children[..open], parent, indent, inline);
        let inner = &children[open + 1..close];
        let suffix = &children[close + 1..];
        let args = self.print_delimited_elements(
            inner,
            parent,
            indent,
            inline,
            "(",
            ")",
            false,
            false,
            true,
            self.elements_have_line_comment(inner),
        );
        let suffix_text = if suffix.is_empty() {
            String::new()
        } else {
            self.print_elements(suffix, parent, indent, inline)
        };
        format!("{prefix}{args}{suffix_text}")
    }

    // -- helpers ----------------------------------------------------------------------

    fn significant_elements(&self, id: NodeId) -> Vec<Element> {
        self.tree
            .children(id)
            .iter()
            .copied()
            .filter(|element| match *element {
                Element::Node(_) => true,
                Element::Token(t) => {
                    let kind = self.tree.token(t).kind;
                    kind != TokenKind::Whitespace && kind != TokenKind::Eof
                }
            })
            .collect()
    }

    fn first_significant_kind(&self, id: NodeId) -> Option<TokenKind> {
        for element in self.tree.children(id) {
            match *element {
                Element::Token(t) => {
                    let kind = self.tree.token(t).kind;
                    if !kind.is_trivia() && kind != TokenKind::Eof {
                        return Some(kind);
                    }
                }
                Element::Node(child) => {
                    if let Some(kind) = self.first_significant_kind(child) {
                        return Some(kind);
                    }
                }
            }
        }
        None
    }

    fn last_significant_kind(&self, id: NodeId) -> Option<TokenKind> {
        for element in self.tree.children(id).iter().rev() {
            match *element {
                Element::Token(t) => {
                    let kind = self.tree.token(t).kind;
                    if !kind.is_trivia() && kind != TokenKind::Eof {
                        return Some(kind);
                    }
                }
                Element::Node(child) => {
                    if let Some(kind) = self.last_significant_kind(child) {
                        return Some(kind);
                    }
                }
            }
        }
        None
    }

    fn elements_have_line_comment(&self, elements: &[Element]) -> bool {
        fn walk(tree: &Tree, id: NodeId) -> bool {
            for element in tree.children(id) {
                match *element {
                    Element::Token(t) => {
                        if matches!(
                            tree.token(t).kind,
                            TokenKind::LineComment | TokenKind::DocComment
                        ) {
                            return true;
                        }
                    }
                    Element::Node(child) => {
                        if walk(tree, child) {
                            return true;
                        }
                    }
                }
            }
            false
        }
        elements.iter().any(|element| match *element {
            Element::Token(t) => matches!(
                self.tree.token(t).kind,
                TokenKind::LineComment | TokenKind::DocComment
            ),
            Element::Node(child) => walk(self.tree, child),
        })
    }

    fn has_line_comment(&self, id: NodeId) -> bool {
        self.elements_have_line_comment(self.tree.children(id))
    }

    #[allow(dead_code)]
    fn span_of(&self, id: NodeId) -> Span {
        self.tree.span(id)
    }
}

pub fn is_item_keyword(kind: TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Keyword(
            Keyword::Fn
                | Keyword::Struct
                | Keyword::Enum
                | Keyword::Trait
                | Keyword::Impl
                | Keyword::Type
                | Keyword::Mod
                | Keyword::Import
                | Keyword::Const
        )
    )
}
