//! `zyl bindgen`: a restricted C header parser that emits Zyl declarations.
//!
//! The subset is deliberately small: scalar types, pointers, enums, structs
//! and function declarations. `#include` is ignored; every other directive
//! is an error, because macros and conditionals must be resolved before the
//! boundary is declared. Anything without an honest Zyl mapping is rejected
//! with a message instead of being guessed.

use std::collections::HashMap;
use std::fmt;

/// One rejected construct, positioned in the C header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub line: usize,
    pub column: usize,
    pub message: String,
}

impl Error {
    fn new(line: usize, column: usize, message: impl Into<String>) -> Self {
        Error {
            line,
            column,
            message: message.into(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}: {}", self.line, self.column, self.message)
    }
}

impl std::error::Error for Error {}

/// Translate one restricted C header into Zyl declarations.
pub fn bindgen(source_name: &str, source: &str) -> Result<String, Error> {
    let clean = preprocess(source)?;
    let tokens = lex(&clean)?;
    let mut parser = Parser::new(tokens);
    parser.parse_file()?;
    Ok(parser.render(source_name))
}

// -- preprocessing -----------------------------------------------------------

/// Strip comments and `#include` lines while keeping every newline, so token
/// positions still point at the original header.
fn preprocess(source: &str) -> Result<String, Error> {
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len());
    let mut index = 0usize;
    let mut line = 1usize;
    let mut column = 1usize;
    let mut line_start = true;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte >= 0x80 {
            return Err(Error::new(
                line,
                column,
                "non-ASCII bytes are not supported in C declarations",
            ));
        }
        if line_start && (byte == b' ' || byte == b'\t') {
            out.push(byte as char);
            index += 1;
            column += 1;
            continue;
        }
        if line_start && byte == b'#' {
            let start = index;
            while index < bytes.len() && bytes[index] != b'\n' {
                index += 1;
            }
            let directive = source[start..index].trim();
            let name = directive
                .trim_start_matches('#')
                .trim_start()
                .split(|c: char| c.is_whitespace() || c == '<' || c == '"')
                .next()
                .unwrap_or("");
            if name != "include" {
                return Err(Error::new(
                    line,
                    1,
                    format!(
                        "the preprocessor is not supported: `#{name}`; resolve it before bindgen (only `#include` is ignored)"
                    ),
                ));
            }
            out.push('\n');
            line += 1;
            column = 1;
            line_start = true;
            if index < bytes.len() {
                index += 1;
            }
            continue;
        }
        match byte {
            b'\n' => {
                out.push('\n');
                line += 1;
                column = 1;
                line_start = true;
                index += 1;
            }
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                while index < bytes.len() && bytes[index] != b'\n' {
                    out.push(' ');
                    index += 1;
                    column += 1;
                }
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                let (start_line, start_column) = (line, column);
                out.push(' ');
                out.push(' ');
                index += 2;
                column += 2;
                let mut closed = false;
                while index < bytes.len() {
                    if bytes[index] == b'*' && bytes.get(index + 1) == Some(&b'/') {
                        out.push(' ');
                        out.push(' ');
                        index += 2;
                        column += 2;
                        closed = true;
                        break;
                    }
                    if bytes[index] == b'\n' {
                        out.push('\n');
                        line += 1;
                        column = 1;
                    } else {
                        out.push(' ');
                        column += 1;
                    }
                    index += 1;
                }
                if !closed {
                    return Err(Error::new(
                        start_line,
                        start_column,
                        "unterminated block comment",
                    ));
                }
            }
            b'"' | b'\'' => {
                // Keep literals intact so the lexer can reject them with a
                // position instead of misparsing the rest of the line.
                let quote = byte;
                out.push(byte as char);
                index += 1;
                column += 1;
                while index < bytes.len() {
                    let current = bytes[index];
                    out.push(current as char);
                    index += 1;
                    column += 1;
                    if current == b'\n' {
                        line += 1;
                        column = 1;
                    } else if current == b'\\' {
                        if index < bytes.len() {
                            out.push(bytes[index] as char);
                            index += 1;
                            column += 1;
                        }
                    } else if current == quote {
                        break;
                    }
                }
                line_start = false;
            }
            _ => {
                out.push(byte as char);
                index += 1;
                column += 1;
                if byte != b' ' && byte != b'\t' {
                    line_start = false;
                }
            }
        }
    }
    Ok(out)
}

// -- lexer -------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
enum Kind {
    Ident(String),
    Num(i64),
    Punct(char),
    Ellipsis,
}

#[derive(Clone, Debug)]
struct Tok {
    kind: Kind,
    line: usize,
    column: usize,
}

fn lex(source: &str) -> Result<Vec<Tok>, Error> {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut index = 0usize;
    let mut line = 1usize;
    let mut column = 1usize;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'\n' {
            line += 1;
            column = 1;
            index += 1;
            continue;
        }
        if byte == b' ' || byte == b'\t' || byte == b'\r' {
            index += 1;
            column += 1;
            continue;
        }
        if byte.is_ascii_alphabetic() || byte == b'_' {
            let start = index;
            let (start_line, start_column) = (line, column);
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
            {
                index += 1;
                column += 1;
            }
            tokens.push(Tok {
                kind: Kind::Ident(source[start..index].to_string()),
                line: start_line,
                column: start_column,
            });
            continue;
        }
        if byte.is_ascii_digit() {
            let start = index;
            let (start_line, start_column) = (line, column);
            if byte == b'0' && matches!(bytes.get(index + 1), Some(b'x') | Some(b'X')) {
                index += 2;
                column += 2;
                while index < bytes.len() && bytes[index].is_ascii_hexdigit() {
                    index += 1;
                    column += 1;
                }
                let digits = &source[start + 2..index];
                let value = i64::from_str_radix(digits, 16).map_err(|_| {
                    Error::new(
                        start_line,
                        start_column,
                        "integer literal does not fit in i64",
                    )
                })?;
                tokens.push(Tok {
                    kind: Kind::Num(value),
                    line: start_line,
                    column: start_column,
                });
            } else {
                while index < bytes.len() && bytes[index].is_ascii_digit() {
                    index += 1;
                    column += 1;
                }
                let value: i64 = source[start..index].parse().map_err(|_| {
                    Error::new(
                        start_line,
                        start_column,
                        "integer literal does not fit in i64",
                    )
                })?;
                tokens.push(Tok {
                    kind: Kind::Num(value),
                    line: start_line,
                    column: start_column,
                });
            }
            continue;
        }
        if byte == b'.'
            && bytes.get(index + 1) == Some(&b'.')
            && bytes.get(index + 2) == Some(&b'.')
        {
            tokens.push(Tok {
                kind: Kind::Ellipsis,
                line,
                column,
            });
            index += 3;
            column += 3;
            continue;
        }
        if b"{}()[];,*-=+~".contains(&byte) {
            tokens.push(Tok {
                kind: Kind::Punct(byte as char),
                line,
                column,
            });
            index += 1;
            column += 1;
            continue;
        }
        if byte == b'"' || byte == b'\'' {
            return Err(Error::new(
                line,
                column,
                "string and character literals are not supported in declarations",
            ));
        }
        return Err(Error::new(
            line,
            column,
            format!("unexpected character `{}`", byte as char),
        ));
    }
    Ok(tokens)
}

// -- types -------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
enum Ty {
    Void,
    Scalar(&'static str),
    Ptr { to: Box<Ty>, is_const: bool },
    Named(String),
}

impl Ty {
    fn render(&self) -> String {
        match self {
            Ty::Void => "()".to_string(),
            Ty::Scalar(name) => (*name).to_string(),
            Ty::Ptr { to, is_const } => {
                let qualifier = if *is_const { "const" } else { "mut" };
                format!("*{qualifier} {}", to.render())
            }
            Ty::Named(name) => name.clone(),
        }
    }

    fn pointer_constness(&self) -> Option<bool> {
        match self {
            Ty::Ptr { is_const, .. } => Some(*is_const),
            _ => None,
        }
    }
}

struct Base {
    ty: Ty,
    is_const: bool,
}

struct StructDef {
    name: String,
    /// `None` for an opaque declaration (`struct Handle;`).
    fields: Option<Vec<(String, Ty)>>,
}

struct EnumDef {
    name: String,
    items: Vec<(String, i64)>,
}

struct FuncDef {
    name: String,
    params: Vec<(String, Ty)>,
    ret: Ty,
}

// -- parser ------------------------------------------------------------------

struct Parser {
    tokens: Vec<Tok>,
    pos: usize,
    typedefs: HashMap<String, Ty>,
    structs: Vec<StructDef>,
    enums: Vec<EnumDef>,
    funcs: Vec<FuncDef>,
}

impl Parser {
    fn new(tokens: Vec<Tok>) -> Self {
        let mut typedefs = HashMap::new();
        for (name, ty) in [
            ("size_t", Ty::Scalar("u64")),
            ("ssize_t", Ty::Scalar("i64")),
            ("uintptr_t", Ty::Scalar("u64")),
            ("intptr_t", Ty::Scalar("i64")),
            ("int8_t", Ty::Scalar("i8")),
            ("int16_t", Ty::Scalar("i16")),
            ("int32_t", Ty::Scalar("i32")),
            ("int64_t", Ty::Scalar("i64")),
            ("uint8_t", Ty::Scalar("u8")),
            ("uint16_t", Ty::Scalar("u16")),
            ("uint32_t", Ty::Scalar("u32")),
            ("uint64_t", Ty::Scalar("u64")),
        ] {
            typedefs.insert(name.to_string(), ty);
        }
        Parser {
            tokens,
            pos: 0,
            typedefs,
            structs: Vec::new(),
            enums: Vec::new(),
            funcs: Vec::new(),
        }
    }

    fn parse_file(&mut self) -> Result<(), Error> {
        while !self.at_eof() {
            if self.eat_kw("typedef") {
                self.parse_typedef()?;
            } else if self.at_kw("struct") {
                self.parse_struct_item(false)?;
                self.expect(";", "`;` after a struct declaration")?;
            } else if self.at_kw("enum") {
                self.parse_enum_item(false)?;
                self.expect(";", "`;` after an enum declaration")?;
            } else if self.at_kw("union") {
                return Err(self.error_here(
                    "unions are not supported; declare a struct and document the active field",
                ));
            } else if self.eat_kw("extern") {
                // A C linkage prefix is noise for bindgen.
            } else {
                self.parse_declaration()?;
            }
        }
        Ok(())
    }

    fn parse_typedef(&mut self) -> Result<(), Error> {
        if self.at_kw("struct") {
            self.parse_struct_item(true)?;
            self.expect(";", "`;` after a struct typedef")
        } else if self.at_kw("enum") {
            self.parse_enum_item(true)?;
            self.expect(";", "`;` after an enum typedef")
        } else if self.at_kw("union") {
            Err(self.error_here("unions are not supported"))
        } else {
            let base = self.parse_base_type()?;
            let name = self.expect_ident("a typedef name")?;
            self.expect(";", "`;` after a typedef")?;
            self.check_name(&name, "type")?;
            self.register_name(&name, base.ty)
        }
    }

    fn parse_struct_item(&mut self, typedef_mode: bool) -> Result<(), Error> {
        self.expect_kw("struct")?;
        let tag = if self.at_ident() {
            Some(self.expect_ident("a struct tag")?)
        } else {
            None
        };
        if self.eat_punct('{') {
            // The Zyl name is the tag when there is one; a typedef alias
            // points at the same struct. Anonymous structs must be typedef'd.
            let index = if let Some(tag) = &tag {
                self.check_name(tag, "struct")?;
                let index = self.struct_index(tag).unwrap_or_else(|| {
                    self.structs.push(StructDef {
                        name: tag.clone(),
                        fields: None,
                    });
                    self.structs.len() - 1
                });
                if !self.typedefs.contains_key(tag) {
                    self.register_name(tag, Ty::Named(tag.clone()))?;
                }
                Some(index)
            } else {
                None
            };
            let mut fields = Vec::new();
            while !self.at_punct('}') {
                if self.at_eof() {
                    return Err(self.error_here("unterminated struct body"));
                }
                let base = self.parse_base_type()?;
                loop {
                    let ty = self.parse_member_declarator(base.ty.clone(), base.is_const)?;
                    let field = self.expect_ident("a field name")?;
                    self.check_name(&field, "field")?;
                    if self.at_punct('[') {
                        return Err(self.error_here(
                            "inline arrays change the layout and are not supported; use a pointer and a length",
                        ));
                    }
                    fields.push((field, ty));
                    if !self.eat_punct(',') {
                        break;
                    }
                }
                self.expect(";", "`;` after a struct field")?;
            }
            self.expect_punct('}')?;
            let alias = if typedef_mode {
                Some(self.expect_ident("a typedef name for the struct")?)
            } else {
                None
            };
            let zyl_name = match (&tag, &alias) {
                (Some(tag), _) => tag.clone(),
                (None, Some(alias)) => {
                    self.check_name(alias, "type")?;
                    alias.clone()
                }
                (None, None) => {
                    return Err(self.error_here(
                        "an anonymous struct needs a typedef name: `typedef struct { ... } Name;`",
                    ));
                }
            };
            match index {
                Some(index) => self.structs[index].fields = Some(fields),
                None => self.structs.push(StructDef {
                    name: zyl_name.clone(),
                    fields: Some(fields),
                }),
            }
            if let Some(alias) = &alias {
                self.check_name(alias, "type")?;
                if Some(alias) != tag.as_ref() {
                    self.register_name(alias, Ty::Named(zyl_name))?;
                }
            }
            Ok(())
        } else {
            let Some(tag) = tag else {
                return Err(self.error_here("expected a struct name or a body"));
            };
            self.check_name(&tag, "struct")?;
            // A forward declaration is an opaque handle. A later definition
            // fills in the same entry.
            if !self.typedefs.contains_key(&tag) {
                if self.struct_index(&tag).is_none() {
                    self.structs.push(StructDef {
                        name: tag.clone(),
                        fields: None,
                    });
                }
                self.register_name(&tag, Ty::Named(tag.clone()))?;
            }
            if typedef_mode {
                let alias = self.expect_ident("a typedef name for the struct")?;
                self.check_name(&alias, "type")?;
                if alias != tag {
                    self.register_name(&alias, Ty::Named(tag))?;
                }
            }
            Ok(())
        }
    }

    fn parse_enum_item(&mut self, typedef_mode: bool) -> Result<(), Error> {
        self.expect_kw("enum")?;
        let tag = if self.at_ident() {
            Some(self.expect_ident("an enum tag")?)
        } else {
            None
        };
        if !self.eat_punct('{') {
            return Err(self.error_here(
                "an enum declaration needs a body; forward-declared enums are not supported",
            ));
        }
        let mut items = Vec::new();
        let mut next = 0i64;
        while !self.at_punct('}') {
            let name = self.expect_ident("an enumerator")?;
            self.check_name(&name, "enumerator")?;
            let value = if self.eat_punct('=') {
                let negative = self.eat_punct('-');
                let token = self
                    .next()
                    .ok_or_else(|| self.error_here("expected a value"))?;
                let Kind::Num(value) = token.kind else {
                    return Err(Error::new(
                        token.line,
                        token.column,
                        "enumerator values must be integer literals",
                    ));
                };
                if negative { -value } else { value }
            } else {
                next
            };
            items.push((name, value));
            next = value + 1;
            if !self.eat_punct(',') {
                break;
            }
        }
        self.expect_punct('}')?;
        let alias = if typedef_mode {
            Some(self.expect_ident("a typedef name for the enum")?)
        } else {
            None
        };
        let zyl_name = match (&alias, &tag) {
            (Some(alias), _) => {
                self.check_name(alias, "type")?;
                alias.clone()
            }
            (None, Some(tag)) => tag.clone(),
            (None, None) => {
                return Err(self.error_here(
                    "an anonymous enum needs a typedef name: `typedef enum { ... } Name;`",
                ));
            }
        };
        self.check_name(&zyl_name, "enum")?;
        self.enums.push(EnumDef {
            name: zyl_name.clone(),
            items,
        });
        if let Some(tag) = &tag {
            self.register_name(tag, Ty::Named(zyl_name.clone()))?;
        }
        if let Some(alias) = &alias {
            if Some(alias) != tag.as_ref() {
                self.register_name(alias, Ty::Named(zyl_name))?;
            }
        }
        Ok(())
    }

    fn parse_declaration(&mut self) -> Result<(), Error> {
        let base = self.parse_base_type()?;
        if self.at_punct('(') {
            return Err(
                self.error_here("function pointer declarations are not supported; add a shim")
            );
        }
        let mut stars = 0usize;
        while self.eat_punct('*') {
            stars += 1;
            if stars > 1 {
                return Err(self
                    .error_here("pointer-to-pointer declarations are not supported; add a shim"));
            }
            // `T * const p` constrains the pointer itself, not the pointee.
            self.eat_kw("const");
        }
        let name = self.expect_ident("a function name")?;
        self.check_name(&name, "function")?;
        if self.at_punct(';') || self.at_punct(',') {
            return Err(self
                .error_here("global variables are not supported; expose data through functions"));
        }
        if self.at_punct('[') {
            return Err(
                self.error_here("global arrays are not supported; expose them through functions")
            );
        }
        let ret = if stars == 0 {
            base.ty
        } else {
            Ty::Ptr {
                to: Box::new(base.ty),
                is_const: base.is_const,
            }
        };
        if !self.at_punct('(') {
            return Err(self.error_here("expected `(` and a parameter list"));
        }
        let params = self.parse_param_list()?;
        self.expect(";", "`;` after a declaration")?;
        self.funcs.push(FuncDef { name, params, ret });
        Ok(())
    }

    fn parse_param_list(&mut self) -> Result<Vec<(String, Ty)>, Error> {
        self.expect_punct('(')?;
        if self.eat_punct(')') {
            return Ok(Vec::new());
        }
        if self.at_kw("void") && self.peek_punct(1, ')') {
            self.bump();
            self.expect_punct(')')?;
            return Ok(Vec::new());
        }
        let mut params = Vec::new();
        loop {
            if self.eat_ellipsis() {
                return Err(
                    self.error_here("variadic functions are not supported; add a fixed-arity shim")
                );
            }
            let base = self.parse_base_type()?;
            let mut ty = self.parse_member_declarator(base.ty, base.is_const)?;
            let name = if self.at_ident() {
                self.expect_ident("a parameter name")?
            } else {
                format!("arg{}", params.len())
            };
            self.check_name(&name, "parameter")?;
            if self.at_punct('[') {
                if matches!(ty, Ty::Ptr { .. }) {
                    return Err(self.error_here("arrays of pointers are not supported; add a shim"));
                }
                // A parameter array decays to a pointer at the boundary.
                self.bump();
                if self.at_punct(']') {
                    self.bump();
                } else {
                    while !self.at_punct(']') && !self.at_eof() {
                        self.bump();
                    }
                    self.expect_punct(']')?;
                }
                ty = Ty::Ptr {
                    to: Box::new(ty),
                    is_const: base.is_const,
                };
            }
            if self.at_punct('(') {
                return Err(self.error_here("function pointer parameters are not supported"));
            }
            params.push((name, ty));
            if !self.eat_punct(',') {
                break;
            }
            if self.at_punct(')') {
                break;
            }
        }
        self.expect_punct(')')?;
        Ok(params)
    }

    fn parse_member_declarator(&mut self, base: Ty, base_is_const: bool) -> Result<Ty, Error> {
        let mut is_pointer = false;
        if self.eat_punct('*') {
            is_pointer = true;
            // `T * const` qualifies the pointer itself.
            self.eat_kw("const");
            if self.at_punct('*') {
                return Err(self
                    .error_here("pointer-to-pointer declarations are not supported; add a shim"));
            }
            if self.at_punct('(') {
                return Err(
                    self.error_here("function pointer declarations are not supported; add a shim")
                );
            }
        }
        if is_pointer {
            Ok(Ty::Ptr {
                to: Box::new(base),
                is_const: base_is_const,
            })
        } else {
            Ok(base)
        }
    }

    fn parse_base_type(&mut self) -> Result<Base, Error> {
        let mut is_const = false;
        let mut signed = false;
        let mut unsigned = false;
        let mut longs = 0usize;
        let mut short = false;
        let mut fundamental: Option<Fundamental> = None;
        let mut named: Option<Ty> = None;
        loop {
            if self.eat_kw("const") {
                is_const = true;
            } else if self.eat_kw("volatile")
                || self.eat_kw("restrict")
                || self.eat_kw("register")
                || self.eat_kw("static")
                || self.eat_kw("inline")
            {
                // Storage and aliasing qualifiers do not change the ABI type.
            } else if self.eat_kw("signed") {
                signed = true;
            } else if self.eat_kw("unsigned") {
                unsigned = true;
            } else if self.eat_kw("long") {
                longs += 1;
            } else if self.eat_kw("short") {
                short = true;
            } else if self.eat_kw("int") {
                self.set_fundamental(&mut fundamental, Fundamental::Int)?;
            } else if self.eat_kw("char") {
                self.set_fundamental(&mut fundamental, Fundamental::Char)?;
            } else if self.eat_kw("void") {
                self.set_fundamental(&mut fundamental, Fundamental::Void)?;
            } else if self.eat_kw("float") {
                self.set_fundamental(&mut fundamental, Fundamental::Float)?;
            } else if self.eat_kw("double") {
                self.set_fundamental(&mut fundamental, Fundamental::Double)?;
            } else if self.at_kw("struct") {
                named = Some(self.parse_struct_reference()?);
                break;
            } else if self.at_kw("enum") {
                named = Some(self.parse_enum_reference()?);
                break;
            } else if self.at_kw("union") {
                return Err(self.error_here("unions are not supported"));
            } else if self.at_ident() {
                let name = self.peek_ident().unwrap_or_default().to_string();
                if let Some(ty) = self.typedefs.get(&name).cloned() {
                    self.bump();
                    named = Some(ty);
                    break;
                } else {
                    break;
                }
            } else {
                break;
            }
        }
        if let Some(ty) = named {
            if fundamental.is_some() || signed || unsigned || longs > 0 || short {
                return Err(self.error_here("cannot combine a named type with integer modifiers"));
            }
            return Ok(Base { ty, is_const });
        }
        if signed && unsigned {
            return Err(self.error_here("cannot combine `signed` and `unsigned`"));
        }
        if short && longs > 0 {
            return Err(self.error_here("cannot combine `short` and `long`"));
        }
        if fundamental.is_none() && !short && longs == 0 && !signed && !unsigned {
            return Err(self.error_here("expected a type"));
        }
        if fundamental == Some(Fundamental::Void) && (signed || unsigned || longs > 0 || short) {
            return Err(self.error_here("`void` cannot carry integer modifiers"));
        }
        if matches!(
            fundamental,
            Some(Fundamental::Float) | Some(Fundamental::Double)
        ) && (signed || unsigned || longs > 0 || short)
        {
            return Err(self.error_here(
                "floating-point types cannot be signed, unsigned, short or long in this subset",
            ));
        }
        let ty = match fundamental {
            Some(Fundamental::Void) => Ty::Void,
            Some(Fundamental::Float) => Ty::Scalar("f32"),
            Some(Fundamental::Double) => Ty::Scalar("f64"),
            Some(Fundamental::Char) => Ty::Scalar(if signed { "i8" } else { "u8" }),
            Some(Fundamental::Int) | None => {
                if short {
                    Ty::Scalar(if unsigned { "u16" } else { "i16" })
                } else if longs >= 2 {
                    Ty::Scalar(if unsigned { "u64" } else { "i64" })
                } else if longs == 1 {
                    if unsigned {
                        return Err(self.error_here(
                            "`unsigned long` is 32-bit on Windows and 64-bit elsewhere; use `unsigned int` or `unsigned long long`",
                        ));
                    }
                    return Err(self.error_here(
                        "`long` is 32-bit on Windows and 64-bit elsewhere; use `int` or `long long`",
                    ));
                } else {
                    Ty::Scalar(if unsigned { "u32" } else { "i32" })
                }
            }
        };
        Ok(Base { ty, is_const })
    }

    fn parse_struct_reference(&mut self) -> Result<Ty, Error> {
        self.expect_kw("struct")?;
        let tag = self.expect_ident("a struct tag")?;
        if self.at_punct('{') {
            return Err(
                self.error_here("inline struct definitions are only supported at file scope")
            );
        }
        self.typedefs
            .get(&tag)
            .cloned()
            .ok_or_else(|| self.error_here(format!("unknown struct `{tag}`")))
    }

    fn parse_enum_reference(&mut self) -> Result<Ty, Error> {
        self.expect_kw("enum")?;
        let tag = self.expect_ident("an enum tag")?;
        self.typedefs
            .get(&tag)
            .cloned()
            .ok_or_else(|| self.error_here(format!("unknown enum `{tag}`")))
    }

    fn register_name(&mut self, name: &str, ty: Ty) -> Result<(), Error> {
        if self.typedefs.contains_key(name) {
            return Err(self.error_here(format!("`{name}` is declared twice")));
        }
        self.typedefs.insert(name.to_string(), ty);
        Ok(())
    }

    fn set_fundamental(
        &mut self,
        slot: &mut Option<Fundamental>,
        value: Fundamental,
    ) -> Result<(), Error> {
        match slot {
            None => {
                *slot = Some(value);
                Ok(())
            }
            Some(existing) if *existing == value => Ok(()),
            Some(_) => Err(self.error_here("cannot combine two fundamental types")),
        }
    }

    fn struct_index(&self, name: &str) -> Option<usize> {
        self.structs.iter().position(|item| item.name == name)
    }

    fn check_name(&self, name: &str, what: &str) -> Result<(), Error> {
        if zyl_lexer::kind_of_ident(name) != zyl_lexer::TokenKind::Ident {
            return Err(self.error_here(format!(
                "`{name}` is a Zyl keyword and cannot name a {what}; rename it in a shim"
            )));
        }
        if name.starts_with("__") {
            return Err(self.error_here(format!(
                "`{name}` is reserved for the C implementation; rename it in a shim"
            )));
        }
        Ok(())
    }

    // -- rendering ----------------------------------------------------------

    fn render(&self, source_name: &str) -> String {
        let mut out = String::new();
        out.push_str("// Generated by `zyl bindgen`; do not edit.\n");
        out.push_str(&format!("// Source: {source_name}\n"));
        for item in &self.structs {
            out.push('\n');
            out.push_str(&format!("pub struct {} {{", item.name));
            match &item.fields {
                None => out.push_str(" }\n"),
                Some(fields) => {
                    if fields.is_empty() {
                        out.push_str(" }\n");
                    } else {
                        out.push('\n');
                        for (name, ty) in fields {
                            out.push_str(&format!("    {name}: {},\n", ty.render()));
                        }
                        out.push_str("}\n");
                    }
                }
            }
        }
        for item in &self.enums {
            out.push('\n');
            out.push_str(&format!("pub type {} = int;\n", item.name));
            for (name, value) in &item.items {
                out.push_str(&format!("pub const {name}: {} = {value};\n", item.name));
            }
        }
        if !self.funcs.is_empty() {
            out.push_str("\nextern \"C\" {\n");
            for func in &self.funcs {
                let params = func
                    .params
                    .iter()
                    .map(|(name, ty)| {
                        let ownership = match ty.pointer_constness() {
                            Some(true) => "borrowed ",
                            Some(false) => "out ",
                            None => "",
                        };
                        format!("{name}: {ownership}{}", ty.render())
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                out.push_str(&format!(
                    "    fn {}({params}) -> {};\n",
                    func.name,
                    func.ret.render()
                ));
            }
            out.push_str("}\n");
        }
        out
    }

    // -- token helpers ------------------------------------------------------

    fn at_eof(&self) -> bool {
        self.pos >= self.tokens.len()
    }

    fn current(&self) -> Option<&Tok> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<Tok> {
        let token = self.tokens.get(self.pos).cloned();
        if token.is_some() {
            self.pos += 1;
        }
        token
    }

    fn bump(&mut self) {
        if self.pos < self.tokens.len() {
            self.pos += 1;
        }
    }

    fn peek_punct(&self, offset: usize, punct: char) -> bool {
        matches!(
            self.tokens.get(self.pos + offset).map(|token| &token.kind),
            Some(Kind::Punct(found)) if *found == punct
        )
    }

    fn at_punct(&self, punct: char) -> bool {
        self.peek_punct(0, punct)
    }

    fn eat_punct(&mut self, punct: char) -> bool {
        if self.at_punct(punct) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect_punct(&mut self, punct: char) -> Result<(), Error> {
        if self.eat_punct(punct) {
            Ok(())
        } else {
            Err(self.error_here(format!("expected `{punct}`")))
        }
    }

    fn at_ident(&self) -> bool {
        matches!(
            self.current().map(|token| &token.kind),
            Some(Kind::Ident(_))
        )
    }

    fn peek_ident(&self) -> Option<&str> {
        match self.current().map(|token| &token.kind) {
            Some(Kind::Ident(name)) => Some(name),
            _ => None,
        }
    }

    fn at_kw(&self, keyword: &str) -> bool {
        self.peek_ident() == Some(keyword)
    }

    fn eat_kw(&mut self, keyword: &str) -> bool {
        if self.at_kw(keyword) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect_kw(&mut self, keyword: &str) -> Result<(), Error> {
        if self.eat_kw(keyword) {
            Ok(())
        } else {
            Err(self.error_here(format!("expected `{keyword}`")))
        }
    }

    fn eat_ellipsis(&mut self) -> bool {
        if matches!(
            self.current().map(|token| &token.kind),
            Some(Kind::Ellipsis)
        ) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect_ident(&mut self, what: &str) -> Result<String, Error> {
        match self.current().map(|token| token.kind.clone()) {
            Some(Kind::Ident(name)) => {
                self.bump();
                Ok(name)
            }
            _ => Err(self.error_here(format!("expected {what}"))),
        }
    }

    fn expect(&mut self, text: &str, what: &str) -> Result<(), Error> {
        let punct = text.chars().next().unwrap_or(';');
        if self.eat_punct(punct) {
            Ok(())
        } else {
            Err(self.error_here(format!("expected {what}")))
        }
    }

    fn error_here(&self, message: impl Into<String>) -> Error {
        match self.current() {
            Some(token) => Error::new(token.line, token.column, message),
            None => {
                let (line, column) = self
                    .tokens
                    .last()
                    .map(|token| (token.line, token.column + 1))
                    .unwrap_or((1, 1));
                Error::new(line, column, message)
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fundamental {
    Void,
    Char,
    Int,
    Float,
    Double,
}
