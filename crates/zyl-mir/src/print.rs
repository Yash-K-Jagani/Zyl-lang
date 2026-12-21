//! Textual MIR: a debug format (not user syntax) with a parser, so tests
//! can assert `parse(print(p))` has the same block graph as `p`.

use std::collections::HashSet;
use std::fmt;

use zyl_common::Span;
use zyl_sema::ty::AdtId;

use crate::block::{
    AdtDef, AdtKind, BasicBlock, BlockId, FieldDef, Function, Param, ParamKind, Program, Stmt,
    Terminator, VariantDef,
};
use crate::place::{LocalDef, LocalId, Place};
use crate::rvalue::{BinOp, Callee, Constant, Rvalue, UnOp};
use crate::ty::MirTy;

impl fmt::Display for Program {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write_program(f, None)
    }
}

impl Program {
    /// Like `Display`, but prints only the functions reachable from
    /// `roots` (plus every vtable slot target, which the printed
    /// vtables reference). Function indices keep their original
    /// numbers, so calls in kept bodies still resolve when the text
    /// is parsed back. Used by `--emit=mir` so a program that uses one
    /// std module does not dump the whole seeded standard library.
    fn write_program(
        &self,
        f: &mut fmt::Formatter<'_>,
        keep: Option<&HashSet<usize>>,
    ) -> fmt::Result {
        for adt in &self.adts {
            write!(f, "adt {} {} ", adt.id.0, adt.name)?;
            if adt.prelude {
                write!(f, "prelude ")?;
            } else if adt.module_path.is_empty() {
                write!(f, "crate ")?;
            } else {
                write!(f, "crate::{} ", adt.module_path.join("::"))?;
            }
            match adt.kind {
                AdtKind::Struct => {
                    write!(f, "struct {} {{ ", adt.generic_params)?;
                    for (index, field) in adt.fields.iter().enumerate() {
                        if index > 0 {
                            write!(f, ", ")?;
                        }
                        write!(f, "{}: {}", field.name, field.ty)?;
                    }
                    writeln!(f, " }}")?;
                }
                AdtKind::Enum => {
                    write!(f, "enum {} {{ ", adt.generic_params)?;
                    for (index, variant) in adt.variants.iter().enumerate() {
                        if index > 0 {
                            write!(f, ", ")?;
                        }
                        write!(f, "{}", variant.name)?;
                        let named = variant.fields.iter().any(|field| !field.name.is_empty());
                        if named {
                            write!(f, " {{ ")?;
                            for (field_index, field) in variant.fields.iter().enumerate() {
                                if field_index > 0 {
                                    write!(f, ", ")?;
                                }
                                write!(f, "{}: {}", field.name, field.ty)?;
                            }
                            write!(f, " }}")?;
                        } else if !variant.fields.is_empty() {
                            write!(f, "(")?;
                            for (field_index, field) in variant.fields.iter().enumerate() {
                                if field_index > 0 {
                                    write!(f, ", ")?;
                                }
                                write!(f, "{}", field.ty)?;
                            }
                            write!(f, ")")?;
                        }
                    }
                    writeln!(f, " }}")?;
                }
                AdtKind::Opaque => {
                    writeln!(f, "opaque {}", adt.generic_params)?;
                }
            }
        }
        for (index, func) in self.functions.iter().enumerate() {
            if keep.is_some_and(|keep| !keep.contains(&index)) {
                continue;
            }
            write!(f, "fn {index} {}(", func.symbol)?;
            for (param_index, param) in func.params.iter().enumerate() {
                if param_index > 0 {
                    write!(f, ", ")?;
                }
                match param.kind {
                    ParamKind::SelfValue => write!(f, "self")?,
                    ParamKind::SelfRef => write!(f, "&self")?,
                    ParamKind::SelfMutRef => write!(f, "&mut self")?,
                    ParamKind::Normal => write!(f, "{}", param.name)?,
                }
                write!(f, ": {}", param.ty)?;
            }
            writeln!(f, ") -> {} {{", func.ret)?;
            if func.is_extern {
                writeln!(f, "  external")?;
                writeln!(f, "}}")?;
                continue;
            }
            for local in &func.locals {
                write!(f, "  local _{}", local.id.0)?;
                write!(f, ": {}", local.ty)?;
                if local.mutable {
                    write!(f, " mut")?;
                }
                writeln!(f, " {:?}", local.name)?;
            }
            for block in &func.blocks {
                writeln!(f, "  bb{}:", block.id.0)?;
                for stmt in &block.stmts {
                    writeln!(f, "    {stmt}")?;
                }
                if let Some(terminator) = &block.terminator {
                    writeln!(f, "    {terminator}")?;
                }
            }
            writeln!(f, "}}")?;
        }
        for vtable in &self.vtables {
            write!(
                f,
                "vtable {}@{} {} [",
                vtable.trait_name, vtable.trait_id.0, vtable.self_ty
            )?;
            for (index, slot) in vtable.slots.iter().enumerate() {
                if index > 0 {
                    write!(f, ", ")?;
                }
                write!(f, "{slot}")?;
            }
            match vtable.drop_fn {
                Some(drop_fn) => writeln!(f, "] drop {drop_fn}")?,
                None => writeln!(f, "] drop none")?,
            }
        }
        Ok(())
    }
}

impl Program {
    pub fn to_text(&self) -> String {
        format!("{self}")
    }

    /// Text of this program restricted to the functions reachable
    /// from `roots` (see [`Program::write_program`]). Roots that are
    /// out of range are ignored; with no valid root this is the full
    /// text, so library-shaped programs (no entry) keep every body.
    pub fn to_text_reachable_from(&self, roots: &[usize]) -> String {
        fn collect_adts(ty: &MirTy, seen: &mut HashSet<MirTy>, out: &mut Vec<MirTy>) {
            match ty {
                MirTy::Adt { args, .. } => {
                    if seen.insert(ty.clone()) {
                        out.push(ty.clone());
                        for arg in args {
                            collect_adts(arg, seen, out);
                        }
                    }
                }
                MirTy::Ref { inner, .. } | MirTy::RawPtr { inner, .. } => {
                    collect_adts(inner, seen, out);
                }
                MirTy::Tuple(elems) => {
                    for elem in elems {
                        collect_adts(elem, seen, out);
                    }
                }
                MirTy::Array(elem, _) | MirTy::Slice(elem) => collect_adts(elem, seen, out),
                MirTy::Fn(params, ret) => {
                    for param in params {
                        collect_adts(param, seen, out);
                    }
                    collect_adts(ret, seen, out);
                }
                _ => {}
            }
        }
        let mut keep: HashSet<usize> = HashSet::new();
        let mut stack: Vec<usize> = roots
            .iter()
            .copied()
            .filter(|index| *index < self.functions.len())
            .collect();
        if stack.is_empty() {
            return self.to_text();
        }
        // Vtable slots and drop hooks are printed for every vtable, so
        // their targets must survive pruning too.
        for vtable in &self.vtables {
            stack.extend(vtable.slots.iter().copied());
            if let Some(drop_fn) = vtable.drop_fn {
                stack.push(drop_fn);
            }
        }
        loop {
            while let Some(index) = stack.pop() {
                if !keep.insert(index) {
                    continue;
                }
                let Some(func) = self.functions.get(index) else {
                    continue;
                };
                for block in &func.blocks {
                    for stmt in &block.stmts {
                        let Stmt::Assign { value, .. } = stmt else {
                            continue;
                        };
                        match value {
                            Rvalue::Call {
                                callee: Callee::Fn(target),
                                ..
                            } => stack.push(*target),
                            Rvalue::MakeClosure { func: target, .. } => stack.push(*target),
                            Rvalue::VecSort {
                                cmp_fn: Some(target),
                                ..
                            } => stack.push(*target),
                            _ => {}
                        }
                    }
                }
            }
            // A kept body's `Stmt::Drop` locals need their concrete
            // type's user `drop` instance (stage-0 codegen resolves it
            // by `self_adt` + name, no trait-method reachability edge).
            let mut tys: Vec<MirTy> = Vec::new();
            let mut seen: HashSet<MirTy> = HashSet::new();
            for index in &keep {
                let Some(func) = self.functions.get(*index) else {
                    continue;
                };
                for local in &func.locals {
                    collect_adts(&local.ty, &mut seen, &mut tys);
                }
                collect_adts(&func.ret, &mut seen, &mut tys);
            }
            let mut added = false;
            for ty in &tys {
                let MirTy::Adt { id, .. } = ty else {
                    continue;
                };
                if let Some(index) = self
                    .functions
                    .iter()
                    .position(|func| func.self_adt == Some(*id) && func.name == "drop")
                    && !keep.contains(&index)
                {
                    stack.push(index);
                    added = true;
                }
            }
            if !added {
                break;
            }
        }
        // `format!` drives `Display`, which always prints everything;
        // go through a small adapter so the filter applies.
        struct Filtered<'a>(&'a Program, HashSet<usize>);
        impl fmt::Display for Filtered<'_> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.write_program(f, Some(&self.1))
            }
        }
        format!("{}", Filtered(self, keep))
    }

    pub fn parse(text: &str) -> Result<Program, String> {
        let tokens = tokenize(text)?;
        let mut parser = Parser {
            tokens,
            pos: 0,
            adt_names: std::collections::HashMap::new(),
        };
        parser.parse_program()
    }
}

#[derive(Clone, PartialEq, Debug)]
enum Tok {
    Ident(String),
    Num(String),
    Str(String),
    Chr(char),
    Sym(String),
}

fn tokenize(text: &str) -> Result<Vec<Tok>, String> {
    let bytes = text.as_bytes();
    let mut tokens = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        match byte {
            b' ' | b'\t' | b'\r' | b'\n' => index += 1,
            b'"' => {
                let (value, next) = read_quoted(text, index, '"')?;
                tokens.push(Tok::Str(value));
                index = next;
            }
            b'\'' => {
                let (value, next) = read_quoted(text, index, '\'')?;
                let mut chars = value.chars();
                let ch = chars.next().ok_or("empty char literal")?;
                if chars.next().is_some() {
                    return Err("char literal has more than one character".to_string());
                }
                tokens.push(Tok::Chr(ch));
                index = next;
            }
            b'0'..=b'9' => {
                let start = index;
                while index < bytes.len()
                    && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
                {
                    index += 1;
                }
                // Float tail: `.` followed by a digit (but not `..`, and
                // not a field-chain number like the `0`s in `payload _1.0.0`,
                // which directly follow a `.`).
                let after_dot = start > 0 && bytes[start - 1] == b'.';
                if !after_dot
                    && index + 1 < bytes.len()
                    && bytes[index] == b'.'
                    && bytes[index + 1].is_ascii_digit()
                {
                    index += 1;
                    while index < bytes.len() && bytes[index].is_ascii_digit() {
                        index += 1;
                    }
                }
                // Exponent.
                if index < bytes.len() && (bytes[index] == b'e' || bytes[index] == b'E') {
                    let mut scan = index + 1;
                    if scan < bytes.len() && (bytes[scan] == b'+' || bytes[scan] == b'-') {
                        scan += 1;
                    }
                    if scan < bytes.len() && bytes[scan].is_ascii_digit() {
                        index = scan;
                        while index < bytes.len() && bytes[index].is_ascii_digit() {
                            index += 1;
                        }
                    }
                }
                tokens.push(Tok::Num(text[start..index].to_string()));
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'$' => {
                let start = index;
                while index < bytes.len()
                    && (bytes[index].is_ascii_alphanumeric()
                        || bytes[index] == b'_'
                        || bytes[index] == b'$')
                {
                    index += 1;
                }
                tokens.push(Tok::Ident(text[start..index].to_string()));
            }
            _ => {
                let rest = &text[index..];
                for symbol in ["..=", "->", "..", "==", "!=", "<=", ">=", "<<", ">>"] {
                    if rest.starts_with(symbol) {
                        tokens.push(Tok::Sym(symbol.to_string()));
                        index += symbol.len();
                        break;
                    }
                }
                if tokens.last().is_some_and(|token| {
                    matches!(token, Tok::Sym(text) if text == "..=" || text == "->" || text == ".." || text == "==" || text == "!=" || text == "<=" || text == ">=" || text == "<<" || text == ">>")
                        && index > 0
                }) {
                    continue;
                }
                let ch = text[index..].chars().next().ok_or("unexpected end")?;
                tokens.push(Tok::Sym(ch.to_string()));
                index += ch.len_utf8();
            }
        }
    }
    Ok(tokens)
}

fn read_quoted(text: &str, start: usize, quote: char) -> Result<(String, usize), String> {
    let mut out = String::new();
    let mut chars = text[start..].char_indices();
    let _ = chars.next(); // opening quote
    while let Some((offset, ch)) = chars.next() {
        let consumed = offset + ch.len_utf8();
        match ch {
            '\\' => {
                let (_, escaped) = chars.next().ok_or("unterminated escape")?;
                match escaped {
                    'n' => {
                        out.push('\n');
                        offset + 2
                    }
                    'r' => {
                        out.push('\r');
                        offset + 2
                    }
                    't' => {
                        out.push('\t');
                        offset + 2
                    }
                    '0' => {
                        out.push('\0');
                        offset + 2
                    }
                    '\\' => {
                        out.push('\\');
                        offset + 2
                    }
                    '"' => {
                        out.push('"');
                        offset + 2
                    }
                    '\'' => {
                        out.push('\'');
                        offset + 2
                    }
                    'u' => {
                        // \u{XXXX}
                        let mut hex = String::new();
                        let mut end = offset + 2;
                        let mut inner = chars.clone();
                        if let Some((_, '{')) = inner.next() {
                            end += 1;
                            for (_, digit) in inner.by_ref() {
                                end += digit.len_utf8();
                                if digit == '}' {
                                    break;
                                }
                                hex.push(digit);
                            }
                            // Advance the outer iterator past what we read.
                            let skip = end - (offset + 2);
                            for _ in 0..skip {
                                let _ = chars.next();
                            }
                            let code =
                                u32::from_str_radix(&hex, 16).map_err(|_| "bad unicode escape")?;
                            out.push(char::from_u32(code).ok_or("invalid scalar")?);
                        } else {
                            return Err("bad unicode escape".to_string());
                        }
                        end
                    }
                    other => {
                        out.push('\\');
                        out.push(other);
                        offset + 2
                    }
                };
            }
            ch if ch == quote => return Ok((out, start + consumed)),
            ch => out.push(ch),
        }
    }
    Err("unterminated quoted literal".to_string())
}

struct Parser {
    tokens: Vec<Tok>,
    pos: usize,
    adt_names: std::collections::HashMap<String, AdtId>,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Result<Tok, String> {
        let token = self
            .tokens
            .get(self.pos)
            .cloned()
            .ok_or("unexpected end of MIR")?;
        self.pos += 1;
        Ok(token)
    }

    fn eat_sym(&mut self, sym: &str) -> bool {
        if matches!(self.peek(), Some(Tok::Sym(value)) if value == sym) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect_sym(&mut self, sym: &str) -> Result<(), String> {
        if self.eat_sym(sym) {
            Ok(())
        } else {
            Err(format!("expected `{sym}`, found {:?}", self.peek()))
        }
    }

    fn eat_ident(&mut self, ident: &str) -> bool {
        if matches!(self.peek(), Some(Tok::Ident(value)) if value == ident) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect_ident(&mut self) -> Result<String, String> {
        match self.next()? {
            Tok::Ident(value) => Ok(value),
            other => Err(format!("expected identifier, found {other:?}")),
        }
    }

    fn expect_num(&mut self) -> Result<String, String> {
        let mut sign = String::new();
        if self.eat_sym("-") {
            sign.push('-');
        }
        match self.next()? {
            Tok::Num(value) => Ok(format!("{sign}{value}")),
            other => Err(format!("expected number, found {other:?}")),
        }
    }

    fn parse_program(&mut self) -> Result<Program, String> {
        let mut program = Program::default();
        while self.pos < self.tokens.len() {
            if self.eat_ident("adt") {
                let adt = self.parse_adt()?;
                self.adt_names.insert(adt.name.clone(), adt.id);
                program.adts.push(adt);
            } else if self.eat_ident("fn") {
                let func = self.parse_function()?;
                program.functions.push(func);
            } else if self.eat_ident("vtable") {
                let trait_name = self.expect_ident()?;
                self.expect_sym("@")?;
                let trait_id: u32 = self.expect_num()?.parse().map_err(|_| "bad trait id")?;
                let self_ty = self.parse_ty()?;
                self.expect_sym("[")?;
                let mut slots: Vec<usize> = Vec::new();
                if !self.eat_sym("]") {
                    loop {
                        slots.push(self.expect_num()?.parse().map_err(|_| "bad vtable slot")?);
                        if !self.eat_sym(",") {
                            break;
                        }
                    }
                    self.expect_sym("]")?;
                }
                let drop_fn = if self.eat_ident("drop") {
                    if self.eat_ident("none") {
                        None
                    } else {
                        Some(
                            self.expect_num()?
                                .parse()
                                .map_err(|_| "bad vtable drop slot")?,
                        )
                    }
                } else {
                    None
                };
                program.vtables.push(crate::block::VTableDef {
                    trait_id: zyl_sema::ty::TraitId(trait_id),
                    trait_name,
                    self_ty,
                    slots,
                    drop_fn,
                });
            } else {
                return Err(format!("expected `adt` or `fn`, found {:?}", self.peek()));
            }
        }
        program.entry = program
            .functions
            .iter()
            .position(|func| func.symbol == "zyl_main");
        Ok(program)
    }

    fn parse_adt(&mut self) -> Result<AdtDef, String> {
        let id_text = self.expect_num()?;
        let id = AdtId(id_text.parse().map_err(|_| "bad adt id")?);
        let name = self.expect_ident()?;
        // Module path: `prelude`, `crate`, or `crate::a::b`.
        let first = self.expect_ident()?;
        let prelude = first == "prelude";
        let mut module_path = Vec::new();
        if first == "crate" {
            while self.eat_sym("::") {
                module_path.push(self.expect_ident()?);
            }
        }
        let kind_word = self.expect_ident()?;
        let generics: usize = self
            .expect_num()?
            .parse()
            .map_err(|_| "bad generic count")?;
        let (kind, fields, variants) = match kind_word.as_str() {
            "struct" => {
                self.expect_sym("{")?;
                let fields = self.parse_named_fields()?;
                self.expect_sym("}")?;
                (AdtKind::Struct, fields, Vec::new())
            }
            "enum" => {
                self.expect_sym("{")?;
                let mut variants = Vec::new();
                if !self.eat_sym("}") {
                    loop {
                        let variant_name = self.expect_ident()?;
                        let fields = if self.eat_sym("(") {
                            let mut fields = Vec::new();
                            if !self.eat_sym(")") {
                                loop {
                                    fields.push(FieldDef {
                                        name: String::new(),
                                        ty: self.parse_ty()?,
                                        payload: None,
                                    });
                                    if !self.eat_sym(",") {
                                        break;
                                    }
                                }
                                self.expect_sym(")")?;
                            }
                            fields
                        } else if self.eat_sym("{") {
                            let fields = self.parse_named_fields()?;
                            self.expect_sym("}")?;
                            fields
                        } else {
                            Vec::new()
                        };
                        variants.push(VariantDef {
                            name: variant_name,
                            fields,
                        });
                        if !self.eat_sym(",") {
                            break;
                        }
                        if self.eat_sym("}") {
                            break;
                        }
                    }
                    if !matches!(self.peek(), Some(Tok::Sym(value)) if value == "}") {
                        self.expect_sym("}")?;
                    } else {
                        self.pos += 1;
                    }
                }
                (AdtKind::Enum, Vec::new(), variants)
            }
            "opaque" => (AdtKind::Opaque, Vec::new(), Vec::new()),
            other => return Err(format!("unknown adt kind `{other}`")),
        };
        Ok(AdtDef {
            id,
            name,
            module_path,
            kind,
            generic_params: generics,
            prelude,
            fields,
            variants,
        })
    }

    fn parse_named_fields(&mut self) -> Result<Vec<FieldDef>, String> {
        let mut fields = Vec::new();
        if self.eat_sym("}") {
            // Caller expects the closing brace consumed: push back by
            // rewinding one token is fragile; instead handle empty here
            // and accept a missing close in the caller via a marker.
            self.pos -= 1;
            return Ok(fields);
        }
        loop {
            let name = self.expect_ident()?;
            self.expect_sym(":")?;
            let ty = self.parse_ty()?;
            fields.push(FieldDef {
                name,
                ty,
                payload: None,
            });
            if !self.eat_sym(",") {
                break;
            }
            if matches!(self.peek(), Some(Tok::Sym(value)) if value == "}") {
                break;
            }
        }
        Ok(fields)
    }

    fn parse_function(&mut self) -> Result<Function, String> {
        let _index: usize = self.expect_num()?.parse().map_err(|_| "bad fn index")?;
        // Symbol: ident (. ident)*
        let mut symbol = self.expect_ident()?;
        while self.eat_sym(".") {
            symbol.push('.');
            symbol.push_str(&self.expect_ident()?);
        }
        self.expect_sym("(")?;
        let mut header_params: Vec<(String, ParamKind, MirTy)> = Vec::new();
        if !self.eat_sym(")") {
            loop {
                let (kind, name) = if self.eat_sym("&") {
                    let kind = if self.eat_ident("mut") {
                        ParamKind::SelfMutRef
                    } else {
                        ParamKind::SelfRef
                    };
                    (kind, self.expect_ident()?)
                } else {
                    let name = self.expect_ident()?;
                    let kind = if name == "self" {
                        ParamKind::SelfValue
                    } else {
                        ParamKind::Normal
                    };
                    (kind, name)
                };
                self.expect_sym(":")?;
                let ty = self.parse_ty()?;
                header_params.push((name, kind, ty));
                if !self.eat_sym(",") {
                    break;
                }
            }
            self.expect_sym(")")?;
        }
        self.expect_sym("->")?;
        let ret = self.parse_ty()?;

        let params: Vec<Param> = header_params
            .into_iter()
            .enumerate()
            .map(|(index, (name, kind, ty))| Param {
                local: LocalId(index as u32),
                name,
                ty,
                kind,
            })
            .collect();
        let self_adt = params.iter().find_map(|param| match param.kind {
            ParamKind::Normal => None,
            _ => param.ty.deref_ref().adt().map(|(id, _)| id),
        });

        self.expect_sym("{")?;
        if self.eat_ident("external") {
            self.expect_sym("}")?;
            return Ok(Function {
                name: symbol.rsplit('.').next().unwrap_or("extern").to_string(),
                symbol,
                params,
                ret,
                locals: Vec::new(),
                blocks: Vec::new(),
                entry: BlockId(0),
                self_adt,
                span: Span::default(),
                is_extern: true,
            });
        }

        let mut locals: Vec<LocalDef> = Vec::new();
        while self.eat_ident("local") {
            let id = self.parse_local_id()?;
            self.expect_sym(":")?;
            let ty = self.parse_ty()?;
            let mutable = self.eat_ident("mut");
            let name = match self.next()? {
                Tok::Str(value) => value,
                other => return Err(format!("expected local name, found {other:?}")),
            };
            locals.push(LocalDef {
                id,
                name,
                ty,
                mutable,
                span: Span::default(),
            });
        }
        locals.sort_by_key(|local| local.id.0);

        let mut blocks: Vec<BasicBlock> = Vec::new();
        while self.eat_ident("bbstart") || is_block_label(self.peek()) {
            if matches!(self.peek(), Some(Tok::Ident(value)) if value == "bbstart") {
                self.pos += 1;
            }
            let label = self.expect_ident()?;
            let id: u32 = label
                .strip_prefix("bb")
                .ok_or("bad block label")?
                .parse()
                .map_err(|_| "bad block id")?;
            self.expect_sym(":")?;
            let mut stmts = Vec::new();
            let mut terminator = None;
            loop {
                if is_block_label(self.peek())
                    || matches!(self.peek(), Some(Tok::Sym(value)) if value == "}")
                    || matches!(self.peek(), Some(Tok::Ident(value)) if value == "local")
                    || self.pos >= self.tokens.len()
                {
                    break;
                }
                if is_terminator_start(self.peek()) {
                    terminator = Some(self.parse_terminator()?);
                    break;
                }
                let stmt = self.parse_stmt()?;
                stmts.push(stmt);
            }
            while blocks.len() <= id as usize {
                blocks.push(BasicBlock {
                    id: BlockId(blocks.len() as u32),
                    stmts: Vec::new(),
                    terminator: Some(Terminator::Unreachable),
                });
            }
            blocks[id as usize] = BasicBlock {
                id: BlockId(id),
                stmts,
                terminator,
            };
        }
        self.expect_sym("}")?;

        Ok(Function {
            name: symbol.rsplit('.').next().unwrap_or("main").to_string(),
            symbol,
            params,
            ret,
            locals,
            blocks,
            entry: BlockId(0),
            self_adt,
            span: Span::default(),
            is_extern: false,
        })
    }

    fn parse_local_id(&mut self) -> Result<LocalId, String> {
        match self.next()? {
            Tok::Ident(value) => {
                let number: u32 = value
                    .strip_prefix('_')
                    .ok_or("expected a local like `_3`")?
                    .parse()
                    .map_err(|_| "bad local id")?;
                Ok(LocalId(number))
            }
            other => Err(format!("expected a local, found {other:?}")),
        }
    }

    fn parse_block_ref(&mut self) -> Result<BlockId, String> {
        let label = self.expect_ident()?;
        let id: u32 = label
            .strip_prefix("bb")
            .ok_or("expected a block label")?
            .parse()
            .map_err(|_| "bad block id")?;
        Ok(BlockId(id))
    }

    fn parse_stmt(&mut self) -> Result<Stmt, String> {
        if self.eat_ident("contract_check") {
            let cond = self.parse_local_id()?;
            let message = match self.next()? {
                Tok::Str(value) => value,
                other => return Err(format!("expected contract message, found {other:?}")),
            };
            return Ok(Stmt::ContractCheck {
                cond,
                message,
                span: Span::default(),
            });
        }
        if self.eat_ident("assume") {
            let cond = self.parse_local_id()?;
            return Ok(Stmt::Assume {
                cond,
                span: Span::default(),
            });
        }
        if self.eat_ident("free_arena") {
            let local = self.parse_local_id()?;
            return Ok(Stmt::FreeArena {
                local,
                span: Span::default(),
            });
        }
        if self.eat_ident("drop") {
            let place = self.parse_place()?;
            return Ok(Stmt::Drop {
                place,
                span: Span::default(),
            });
        }
        if self.eat_ident("nop") {
            return Ok(Stmt::Nop {
                span: Span::default(),
            });
        }
        let place = self.parse_place()?;
        self.expect_sym("=")?;
        let value = self.parse_rvalue()?;
        Ok(Stmt::Assign {
            place,
            value,
            span: Span::default(),
        })
    }

    fn parse_terminator(&mut self) -> Result<Terminator, String> {
        if self.eat_ident("goto") {
            return Ok(Terminator::Goto(self.parse_block_ref()?));
        }
        if self.eat_ident("switch") {
            let value = self.parse_local_id()?;
            let mut cases = Vec::new();
            let default: BlockId;
            loop {
                self.expect_sym(",")?;
                if self.eat_ident("default") {
                    self.expect_sym("->")?;
                    default = self.parse_block_ref()?;
                    break;
                }
                let number: i128 = self.expect_num()?.parse().map_err(|_| "bad case")?;
                self.expect_sym("->")?;
                cases.push((number, self.parse_block_ref()?));
            }
            return Ok(Terminator::Switch {
                value,
                cases,
                default,
            });
        }
        if self.eat_ident("return") {
            if is_local_token(self.peek()) {
                let local = self.parse_local_id()?;
                return Ok(Terminator::Return(Some(local)));
            }
            return Ok(Terminator::Return(None));
        }
        if self.eat_ident("unreachable") {
            return Ok(Terminator::Unreachable);
        }
        Err(format!("expected terminator, found {:?}", self.peek()))
    }

    fn parse_place(&mut self) -> Result<Place, String> {
        let mut place = if self.eat_sym("*") {
            Place::Deref(Box::new(self.parse_place()?))
        } else if self.eat_ident("payload") {
            self.expect_sym("(")?;
            let base = self.parse_place()?;
            self.expect_sym(",")?;
            let variant: usize = self
                .expect_num()?
                .parse()
                .map_err(|_| "bad payload variant")?;
            self.expect_sym(",")?;
            let index: usize = self
                .expect_num()?
                .parse()
                .map_err(|_| "bad payload index")?;
            self.expect_sym(")")?;
            Place::EnumPayload(Box::new(base), variant, index)
        } else {
            Place::Local(self.parse_local_id()?)
        };
        loop {
            if self.eat_sym(".") {
                let index_text = self.expect_num()?;
                let index: usize = index_text.parse().map_err(|_| "bad field index")?;
                place = Place::Field(Box::new(place), index);
            } else if self.eat_sym("[") {
                let index = self.parse_local_id()?;
                self.expect_sym("]")?;
                place = Place::Index(Box::new(place), index);
            } else {
                break;
            }
        }
        Ok(place)
    }

    fn parse_local_list(&mut self, open: &str, close: &str) -> Result<Vec<LocalId>, String> {
        self.expect_sym(open)?;
        let mut locals = Vec::new();
        if !self.eat_sym(close) {
            loop {
                locals.push(self.parse_local_id()?);
                if !self.eat_sym(",") {
                    break;
                }
            }
            self.expect_sym(close)?;
        }
        Ok(locals)
    }

    fn parse_rvalue(&mut self) -> Result<Rvalue, String> {
        if self.eat_ident("const") {
            return Ok(Rvalue::Const(self.parse_constant()?));
        }
        if self.eat_ident("checked") {
            let op = self.parse_binop()?;
            let lhs = self.parse_local_id()?;
            self.expect_sym(",")?;
            let rhs = self.parse_local_id()?;
            return Ok(Rvalue::Binary {
                op,
                lhs,
                rhs,
                checked: true,
                ty: MirTy::Error,
            });
        }
        if self.eat_ident("arena_new") {
            return Ok(Rvalue::ArenaNew);
        }
        if self.eat_ident("vec_new") {
            self.expect_sym("(")?;
            let elem = self.parse_ty()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::VecNew { elem });
        }
        if self.eat_ident("vec_push") {
            self.expect_sym("(")?;
            let vec = self.parse_place()?;
            self.expect_sym(",")?;
            let value = self.parse_local_id()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::VecPush { vec, value });
        }
        if self.eat_ident("vec_pop") {
            self.expect_sym("(")?;
            let vec = self.parse_place()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::VecPop { vec });
        }
        if self.eat_ident("vec_sort") {
            self.expect_sym("(")?;
            let vec = self.parse_place()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::VecSort { vec, cmp_fn: None });
        }
        if self.eat_ident("vec_sort_cmp") {
            self.expect_sym("(")?;
            let vec = self.parse_place()?;
            self.expect_sym(",")?;
            let slot: usize = self.expect_num()?.parse().map_err(|_| "bad cmp slot")?;
            self.expect_sym(")")?;
            return Ok(Rvalue::VecSort {
                vec,
                cmp_fn: Some(slot),
            });
        }
        if self.eat_ident("vec_slice") {
            self.expect_sym("(")?;
            let vec = self.parse_place()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::VecSlice { vec });
        }
        if self.eat_ident("str_push_char") {
            self.expect_sym("(")?;
            let string = self.parse_place()?;
            self.expect_sym(",")?;
            let ch = self.parse_local_id()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::StrPushChar { string, ch });
        }
        if self.eat_ident("str_push_str") {
            self.expect_sym("(")?;
            let string = self.parse_place()?;
            self.expect_sym(",")?;
            let src = self.parse_local_id()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::StrPushStr { string, src });
        }
        if self.eat_ident("str_chars") {
            self.expect_sym("(")?;
            let string = self.parse_place()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::StrChars { string });
        }
        if self.eat_ident("str_bytes") {
            self.expect_sym("(")?;
            let string = self.parse_place()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::StrBytes { string });
        }
        if self.eat_ident("str_split") {
            self.expect_sym("(")?;
            let string = self.parse_place()?;
            self.expect_sym(",")?;
            let sep = self.parse_local_id()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::StrSplit { string, sep });
        }
        if self.eat_ident("str_trim") {
            self.expect_sym("(")?;
            let string = self.parse_place()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::StrTrim { string });
        }
        if self.eat_ident("str_find") {
            self.expect_sym("(")?;
            let string = self.parse_place()?;
            self.expect_sym(",")?;
            let needle = self.parse_local_id()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::StrFind { string, needle });
        }
        if self.eat_ident("sync_new") {
            self.expect_sym("(")?;
            let value = self.parse_local_id()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::SyncNew { value });
        }
        if self.eat_ident("sync_lock_read") {
            self.expect_sym("(")?;
            let place = self.parse_place()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::SyncLock {
                place,
                write: false,
            });
        }
        if self.eat_ident("sync_lock_write") {
            self.expect_sym("(")?;
            let place = self.parse_place()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::SyncLock { place, write: true });
        }
        if self.eat_ident("guard_data") {
            self.expect_sym("(")?;
            let place = self.parse_place()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::GuardData { place });
        }
        if self.eat_ident("guard_unlock_read") {
            self.expect_sym("(")?;
            let place = self.parse_place()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::GuardUnlock {
                place,
                write: false,
            });
        }
        if self.eat_ident("guard_unlock_write") {
            self.expect_sym("(")?;
            let place = self.parse_place()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::GuardUnlock { place, write: true });
        }
        if self.eat_ident("atomic_new") {
            self.expect_sym("(")?;
            let value = self.parse_local_id()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::AtomicNew { value });
        }
        if self.eat_ident("atomic_cas") {
            self.expect_sym("(")?;
            let place = self.parse_place()?;
            self.expect_sym(",")?;
            let expected = self.parse_local_id()?;
            self.expect_sym(",")?;
            let value = self.parse_local_id()?;
            self.expect_sym(",")?;
            let ordering = self.parse_local_id()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::AtomicCompareExchange {
                place,
                expected,
                value,
                ordering,
            });
        }
        if self.eat_ident("atomic_load") {
            self.expect_sym("(")?;
            let place = self.parse_place()?;
            self.expect_sym(",")?;
            let ordering = self.parse_local_id()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::AtomicLoad { place, ordering });
        }
        if self.eat_ident("atomic_store") {
            self.expect_sym("(")?;
            let place = self.parse_place()?;
            self.expect_sym(",")?;
            let value = self.parse_local_id()?;
            self.expect_sym(",")?;
            let ordering = self.parse_local_id()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::AtomicStore {
                place,
                value,
                ordering,
            });
        }
        if self.eat_ident("atomic_fetch_add") {
            self.expect_sym("(")?;
            let place = self.parse_place()?;
            self.expect_sym(",")?;
            let value = self.parse_local_id()?;
            self.expect_sym(",")?;
            let ordering = self.parse_local_id()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::AtomicFetchAdd {
                place,
                value,
                ordering,
            });
        }
        if self.eat_ident("chan_new") {
            self.expect_sym("(")?;
            let elem = self.parse_ty()?;
            self.expect_sym(",")?;
            let capacity = self.parse_local_id()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::ChanNew { elem, capacity });
        }
        if self.eat_ident("chan_send") {
            self.expect_sym("(")?;
            let sender = self.parse_place()?;
            self.expect_sym(",")?;
            let value = self.parse_local_id()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::ChanSend { sender, value });
        }
        if self.eat_ident("chan_recv") {
            self.expect_sym("(")?;
            let receiver = self.parse_place()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::ChanRecv { receiver });
        }
        if self.eat_ident("chan_close") {
            self.expect_sym("(")?;
            let place = self.parse_place()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::ChanClose { place });
        }
        if self.eat_ident("thread_spawn") {
            self.expect_sym("(")?;
            let closure = self.parse_local_id()?;
            let env_drop = if self.eat_sym(",") {
                if !self.eat_ident("env_drop") {
                    return Err(format!("expected `env_drop`, found {:?}", self.peek()));
                }
                true
            } else {
                false
            };
            self.expect_sym(")")?;
            return Ok(Rvalue::ThreadSpawn { closure, env_drop });
        }
        if self.eat_ident("thread_join") {
            self.expect_sym("(")?;
            let handle = self.parse_place()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::ThreadJoin { handle });
        }
        if self.eat_ident("nursery_new") {
            self.expect_sym("(")?;
            let elem = self.parse_ty()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::NurseryNew { elem });
        }
        if self.eat_ident("nursery_spawn") {
            self.expect_sym("(")?;
            let nursery = self.parse_place()?;
            self.expect_sym(",")?;
            let closure = self.parse_local_id()?;
            let env_drop = if self.eat_sym(",") {
                if !self.eat_ident("env_drop") {
                    return Err(format!("expected `env_drop`, found {:?}", self.peek()));
                }
                true
            } else {
                false
            };
            self.expect_sym(")")?;
            return Ok(Rvalue::NurserySpawn {
                nursery,
                closure,
                env_drop,
            });
        }
        if self.eat_ident("nursery_join_all") {
            self.expect_sym("(")?;
            let nursery = self.parse_place()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::NurseryJoinAll { nursery });
        }
        if self.eat_ident("nursery_cancel") {
            self.expect_sym("(")?;
            let nursery = self.parse_place()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::NurseryCancel { nursery });
        }
        if self.eat_ident("nursery_is_cancelled") {
            self.expect_sym("(")?;
            let nursery = self.parse_place()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::NurseryIsCancelled { nursery });
        }
        if self.eat_ident("try_join") {
            self.expect_sym("(")?;
            let handle = self.parse_place()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::TryJoin { handle });
        }
        if self.eat_ident("try_recv") {
            self.expect_sym("(")?;
            let receiver = self.parse_place()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::TryRecv { receiver });
        }
        if self.eat_ident("now_ms") {
            self.expect_sym("(")?;
            self.expect_sym(")")?;
            return Ok(Rvalue::NowMs);
        }
        if self.eat_ident("sleep_ms") {
            self.expect_sym("(")?;
            let ms = self.parse_local_id()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::SleepMs { ms });
        }
        if self.eat_ident("rc_new") {
            self.expect_sym("(")?;
            let value = self.parse_local_id()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::RcNew { value });
        }
        if self.eat_ident("rc_clone") {
            self.expect_sym("(")?;
            let place = self.parse_place()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::RcClone { place });
        }
        if self.eat_ident("rc_data") {
            self.expect_sym("(")?;
            let place = self.parse_place()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::RcData { place });
        }
        if self.eat_ident("rc_release") {
            self.expect_sym("(")?;
            let place = self.parse_place()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::RcRelease { place });
        }
        if self.eat_ident("vec_map") {
            self.expect_sym("(")?;
            let vec = self.parse_place()?;
            self.expect_sym(",")?;
            let closure = self.parse_local_id()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::VecMap { vec, closure });
        }
        if self.eat_ident("vec_filter") {
            self.expect_sym("(")?;
            let vec = self.parse_place()?;
            self.expect_sym(",")?;
            let closure = self.parse_local_id()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::VecFilter { vec, closure });
        }
        if self.eat_ident("vec_fold") {
            self.expect_sym("(")?;
            let vec = self.parse_place()?;
            self.expect_sym(",")?;
            let closure = self.parse_local_id()?;
            self.expect_sym(",")?;
            let init = self.parse_local_id()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::VecFold { vec, closure, init });
        }
        if self.eat_ident("vec_sort_by") {
            self.expect_sym("(")?;
            let vec = self.parse_place()?;
            self.expect_sym(",")?;
            let closure = self.parse_local_id()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::VecSortBy { vec, closure });
        }
        if self.eat_ident("closure_cap") {
            self.expect_sym("(")?;
            let obj = self.parse_local_id()?;
            self.expect_sym(",")?;
            let index: usize = self
                .expect_num()?
                .parse()
                .map_err(|_| "bad capture index")?;
            self.expect_sym(",")?;
            self.expect_sym("[")?;
            let mut fields = Vec::new();
            if !self.eat_sym("]") {
                loop {
                    fields.push(self.parse_ty()?);
                    if !self.eat_sym(",") {
                        break;
                    }
                }
                self.expect_sym("]")?;
            }
            self.expect_sym(")")?;
            return Ok(Rvalue::ClosureCap { obj, index, fields });
        }
        if self.eat_ident("make_closure") {
            self.expect_sym("(")?;
            let func: usize = self.expect_num()?.parse().map_err(|_| "bad closure slot")?;
            let mut captures = Vec::new();
            while self.eat_sym(",") {
                captures.push(self.parse_local_id()?);
            }
            self.expect_sym(")")?;
            return Ok(Rvalue::MakeClosure { func, captures });
        }
        if self.eat_ident("to_string") {
            self.expect_sym("(")?;
            let value = self.parse_local_id()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::ToString { value });
        }
        if self.eat_ident("size_of") {
            self.expect_sym("(")?;
            let ty = self.parse_ty()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::SizeOf { ty });
        }
        if self.eat_ident("align_of") {
            self.expect_sym("(")?;
            let ty = self.parse_ty()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::AlignOf { ty });
        }
        if self.eat_ident("str_as_str") {
            self.expect_sym("(")?;
            let string = self.parse_place()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::StrAsStr { string });
        }
        if self.eat_ident("str_from_bytes") {
            self.expect_sym("(")?;
            let src = self.parse_local_id()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::StrFromBytes { src });
        }
        if self.eat_ident("str_replace") {
            self.expect_sym("(")?;
            let string = self.parse_place()?;
            self.expect_sym(",")?;
            let from = self.parse_local_id()?;
            self.expect_sym(",")?;
            let to = self.parse_local_id()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::StrReplace { string, from, to });
        }
        if self.eat_ident("map_new") {
            self.expect_sym("(")?;
            let key = self.parse_ty()?;
            self.expect_sym(",")?;
            let val = self.parse_ty()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::MapNew { key, val });
        }
        if self.eat_ident("map_insert") {
            self.expect_sym("(")?;
            let map = self.parse_place()?;
            self.expect_sym(",")?;
            let key = self.parse_local_id()?;
            self.expect_sym(",")?;
            let value = self.parse_local_id()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::MapInsert { map, key, value });
        }
        if self.eat_ident("map_get") {
            self.expect_sym("(")?;
            let map = self.parse_place()?;
            self.expect_sym(",")?;
            let key = self.parse_local_id()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::MapGet { map, key });
        }
        if self.eat_ident("map_remove") {
            self.expect_sym("(")?;
            let map = self.parse_place()?;
            self.expect_sym(",")?;
            let key = self.parse_local_id()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::MapRemove { map, key });
        }
        if self.eat_ident("vec_get") {
            self.expect_sym("(")?;
            let vec = self.parse_place()?;
            self.expect_sym(",")?;
            let index = self.parse_local_id()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::VecGet { vec, index });
        }
        if self.eat_ident("vec_extend") {
            self.expect_sym("(")?;
            let vec = self.parse_place()?;
            self.expect_sym(",")?;
            let src = self.parse_local_id()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::VecExtend { vec, src });
        }
        if self.eat_ident("env_args") {
            self.expect_sym("(")?;
            self.expect_sym(")")?;
            return Ok(Rvalue::EnvArgs);
        }
        if self.eat_ident("env_var") {
            self.expect_sym("(")?;
            let name = self.parse_local_id()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::EnvVar { name });
        }
        if self.eat_ident("vec_with_len") {
            self.expect_sym("(")?;
            let vec = self.parse_place()?;
            self.expect_sym(",")?;
            let len = self.parse_local_id()?;
            let drop_removed = if self.eat_sym(",") {
                let word = self.expect_ident()?;
                if word != "drop" {
                    return Err(format!("expected `drop`, found `{word}`"));
                }
                true
            } else {
                false
            };
            self.expect_sym(")")?;
            return Ok(Rvalue::VecWithLen {
                vec,
                len,
                drop_removed,
            });
        }
        if self.eat_ident("arena_alloc") {
            self.expect_sym("(")?;
            let arena = self.parse_local_id()?;
            self.expect_sym(",")?;
            let value = self.parse_local_id()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::ArenaAlloc { arena, value });
        }
        if self.eat_ident("arena_vec_new") {
            self.expect_sym("(")?;
            let arena = self.parse_local_id()?;
            self.expect_sym(",")?;
            let elem = self.parse_ty()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::ArenaVecNew { arena, elem });
        }
        if self.eat_ident("arena_vec_push") {
            self.expect_sym("(")?;
            let vec = self.parse_place()?;
            self.expect_sym(",")?;
            let value = self.parse_local_id()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::ArenaVecPush { vec, value });
        }
        if self.eat_ident("arena_vec_pop") {
            self.expect_sym("(")?;
            let vec = self.parse_place()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::ArenaVecPop { vec });
        }
        if self.eat_ident("arena_vec_with_len") {
            self.expect_sym("(")?;
            let vec = self.parse_place()?;
            self.expect_sym(",")?;
            let len = self.parse_local_id()?;
            let drop_removed = if self.eat_sym(",") {
                let word = self.expect_ident()?;
                if word != "drop" {
                    return Err(format!("expected `drop`, found `{word}`"));
                }
                true
            } else {
                false
            };
            self.expect_sym(")")?;
            return Ok(Rvalue::ArenaVecWithLen {
                vec,
                len,
                drop_removed,
            });
        }
        if self.eat_ident("arena_vec_get") {
            self.expect_sym("(")?;
            let vec = self.parse_place()?;
            self.expect_sym(",")?;
            let index = self.parse_local_id()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::ArenaVecGet { vec, index });
        }
        if self.eat_ident("cast") {
            let operand = self.parse_local_id()?;
            if !self.eat_ident("as") {
                return Err("expected `as` in cast".to_string());
            }
            let ty = self.parse_ty()?;
            return Ok(Rvalue::Cast { operand, ty });
        }
        if self.eat_ident("dyn_cast") {
            let operand = self.parse_local_id()?;
            if !self.eat_ident("as") {
                return Err("expected `as` in dyn_cast".to_string());
            }
            if !self.eat_ident("vtable") {
                return Err("expected `vtable` in dyn_cast".to_string());
            }
            let vtable: usize = self.expect_num()?.parse().map_err(|_| "bad vtable index")?;
            return Ok(Rvalue::DynCast { operand, vtable });
        }
        if self.eat_ident("box_dyn") {
            let operand = self.parse_local_id()?;
            if !self.eat_ident("as") {
                return Err("expected `as` in box_dyn".to_string());
            }
            if !self.eat_ident("vtable") {
                return Err("expected `vtable` in box_dyn".to_string());
            }
            let vtable: usize = self.expect_num()?.parse().map_err(|_| "bad vtable index")?;
            self.expect_sym("(")?;
            let self_ty = self.parse_ty()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::BoxCast {
                operand,
                vtable: Some(vtable),
                self_ty,
                ty: MirTy::Error,
            });
        }
        if self.eat_ident("box") {
            let operand = self.parse_local_id()?;
            self.expect_sym("(")?;
            let self_ty = self.parse_ty()?;
            self.expect_sym(")")?;
            return Ok(Rvalue::BoxCast {
                operand,
                vtable: None,
                self_ty,
                ty: MirTy::Error,
            });
        }
        if self.eat_ident("call_dyn") {
            let recv = self.parse_local_id()?;
            self.expect_sym(".")?;
            let slot: u32 = self.expect_num()?.parse().map_err(|_| "bad dyn slot")?;
            let args = self.parse_local_list("(", ")")?;
            return Ok(Rvalue::CallDyn {
                recv,
                slot,
                args,
                ty: MirTy::Error,
            });
        }
        if self.eat_sym("&") {
            let mutable = self.eat_ident("mut");
            let place = self.parse_place()?;
            return Ok(Rvalue::Ref { place, mutable });
        }
        if self.eat_ident("len") {
            return Ok(Rvalue::Len(self.parse_place()?));
        }
        if self.eat_ident("slice") {
            return Ok(Rvalue::MakeSlice {
                place: self.parse_place()?,
                elem: MirTy::Error,
            });
        }
        if self.eat_ident("tag") {
            return Ok(Rvalue::EnumTag(self.parse_local_id()?));
        }
        if self.eat_ident("payload") {
            let value = self.parse_local_id()?;
            self.expect_sym(".")?;
            let variant: usize = self.expect_num()?.parse().map_err(|_| "bad variant")?;
            self.expect_sym(".")?;
            let index: usize = self.expect_num()?.parse().map_err(|_| "bad payload")?;
            return Ok(Rvalue::EnumPayload {
                value,
                variant,
                index,
            });
        }
        if self.eat_ident("call") {
            let callee = if self.eat_sym("@") {
                let index_text = self.expect_num()?;
                let index: usize = index_text.parse().map_err(|_| "bad fn index")?;
                Callee::Fn(index)
            } else if is_local_token(self.peek()) {
                Callee::Local(self.parse_local_id()?)
            } else {
                match self.expect_ident()?.as_str() {
                    "print" => Callee::Print,
                    "eprint" => Callee::Eprint,
                    "read_ints" => Callee::ReadInts,
                    "read_bytes" => Callee::ReadBytes,
                    "read_text" => Callee::ReadText,
                    "read_line_raw" => Callee::ReadLine,
                    other => return Err(format!("unknown callee `{other}`")),
                }
            };
            let args = self.parse_local_list("(", ")")?;
            return Ok(Rvalue::Call {
                callee,
                args,
                ty: MirTy::Error,
            });
        }
        if self.eat_ident("tuple") {
            return Ok(Rvalue::Tuple(self.parse_local_list("(", ")")?));
        }
        if self.eat_ident("array") {
            return Ok(Rvalue::Array(self.parse_local_list("[", "]")?));
        }
        if self.eat_ident("struct") {
            let id_text = self.expect_num()?;
            let adt: AdtId = AdtId(id_text.parse().map_err(|_| "bad adt id")?);
            let fields = self.parse_local_list("(", ")")?;
            return Ok(Rvalue::Struct {
                adt,
                ty: MirTy::Error,
                fields,
            });
        }
        if self.eat_ident("variant") {
            let adt_text = self.expect_num()?;
            let adt = AdtId(adt_text.parse().map_err(|_| "bad adt id")?);
            self.expect_sym(".")?;
            let variant: usize = self.expect_num()?.parse().map_err(|_| "bad variant")?;
            let fields = self.parse_local_list("(", ")")?;
            return Ok(Rvalue::Variant {
                adt,
                variant,
                ty: MirTy::Error,
                fields,
            });
        }
        if self.eat_ident("range") {
            let start = self.parse_local_id()?;
            let inclusive = if self.eat_sym("..=") {
                true
            } else {
                self.expect_sym("..")?;
                false
            };
            let end = self.parse_local_id()?;
            return Ok(Rvalue::Range {
                start,
                end,
                inclusive,
                elem: MirTy::Error,
            });
        }
        // Binary before unary: `- _a, _b` (unchecked subtraction) must
        // not be eaten as negation of `_a`. A comma after the first
        // local operand is the binary tell (same for `*` vs deref).
        if is_binop_start(self.peek())
            && matches!(self.tokens.get(self.pos + 2), Some(Tok::Sym(value)) if value == ",")
        {
            let op = self.parse_binop()?;
            let lhs = self.parse_local_id()?;
            self.expect_sym(",")?;
            let rhs = self.parse_local_id()?;
            return Ok(Rvalue::Binary {
                op,
                lhs,
                rhs,
                checked: false,
                ty: MirTy::Error,
            });
        }
        if self.eat_sym("-") || self.eat_sym("!") {
            // The operator was consumed by eat_sym; recover it from position.
            let op = if matches!(self.tokens.get(self.pos - 1), Some(Tok::Sym(value)) if value == "-")
            {
                UnOp::Neg
            } else {
                UnOp::Not
            };
            let operand = self.parse_local_id()?;
            return Ok(Rvalue::Unary {
                op,
                operand,
                ty: MirTy::Error,
            });
        }
        if is_binop_start(self.peek()) {
            // `*` is ambiguous: multiplication `* _a, _b` vs deref `*_a`.
            // A comma after the first local means multiplication.
            let star_is_mul = matches!(self.peek(), Some(Tok::Sym(value)) if value == "*")
                && matches!(self.tokens.get(self.pos + 2), Some(Tok::Sym(value)) if value == ",");
            if !matches!(self.peek(), Some(Tok::Sym(value)) if value == "*") || star_is_mul {
                let op = self.parse_binop()?;
                let lhs = self.parse_local_id()?;
                self.expect_sym(",")?;
                let rhs = self.parse_local_id()?;
                return Ok(Rvalue::Binary {
                    op,
                    lhs,
                    rhs,
                    checked: false,
                    ty: MirTy::Error,
                });
            }
        }
        let place = self.parse_place()?;
        Ok(match place {
            Place::Local(id) => Rvalue::Use(id),
            Place::Field(base, index) => Rvalue::Field {
                place: *base,
                index,
            },
            Place::Index(base, index) => Rvalue::Index {
                place: *base,
                index,
            },
            Place::Deref(inner) => Rvalue::Deref(*inner),
            Place::EnumPayload(base, variant, index) => Rvalue::EnumPayload {
                value: base.root(),
                variant,
                index,
            },
        })
    }

    fn parse_binop(&mut self) -> Result<BinOp, String> {
        match self.next()? {
            Tok::Ident(value) => Ok(match value.as_str() {
                "sat_add" => BinOp::SatAdd,
                "sat_sub" => BinOp::SatSub,
                "sat_mul" => BinOp::SatMul,
                other => return Err(format!("unknown operator `{other}`")),
            }),
            Tok::Sym(value) => Ok(match value.as_str() {
                "+" => BinOp::Add,
                "-" => BinOp::Sub,
                "*" => BinOp::Mul,
                "/" => BinOp::Div,
                "%" => BinOp::Rem,
                "<<" => BinOp::Shl,
                ">>" => BinOp::Shr,
                "&" => BinOp::BitAnd,
                "|" => BinOp::BitOr,
                "^" => BinOp::BitXor,
                "==" => BinOp::Eq,
                "!=" => BinOp::Ne,
                "<" => BinOp::Lt,
                "<=" => BinOp::Le,
                ">" => BinOp::Gt,
                ">=" => BinOp::Ge,
                other => return Err(format!("unknown operator `{other}`")),
            }),
            other => Err(format!("expected operator, found {other:?}")),
        }
    }

    fn parse_constant(&mut self) -> Result<Constant, String> {
        if self.eat_sym("(") {
            self.expect_sym(")")?;
            return Ok(Constant::Unit);
        }
        match self.next()? {
            Tok::Ident(value) if value == "true" => Ok(Constant::Bool(true)),
            Tok::Ident(value) if value == "false" => Ok(Constant::Bool(false)),
            Tok::Num(value) => {
                if value.contains('.') || value.contains('e') || value.contains('E') {
                    let parsed: f64 = value.parse().map_err(|_| "bad float")?;
                    Ok(Constant::Float(parsed))
                } else {
                    let parsed: u128 = value.parse().map_err(|_| "bad integer")?;
                    Ok(Constant::Int {
                        value: parsed,
                        ty: MirTy::Error,
                    })
                }
            }
            Tok::Str(value) => Ok(Constant::Str(value)),
            Tok::Chr(value) => Ok(Constant::Char(value)),
            Tok::Sym(value) if value == "-" => match self.next()? {
                Tok::Num(number) => {
                    let parsed: i128 = format!("-{number}").parse().map_err(|_| "bad int")?;
                    Ok(Constant::Int {
                        value: parsed as u128,
                        ty: MirTy::Error,
                    })
                }
                other => Err(format!("expected number after `-`, found {other:?}")),
            },
            other => Err(format!("expected constant, found {other:?}")),
        }
    }

    fn parse_ty(&mut self) -> Result<MirTy, String> {
        if self.eat_sym("(") {
            if self.eat_sym(")") {
                return Ok(MirTy::Unit);
            }
            let mut elems = Vec::new();
            loop {
                elems.push(self.parse_ty()?);
                if !self.eat_sym(",") {
                    break;
                }
            }
            self.expect_sym(")")?;
            return Ok(MirTy::Tuple(elems));
        }
        if self.eat_sym("[") {
            let elem = Box::new(self.parse_ty()?);
            if self.eat_sym(";") {
                let count: u64 = self.expect_num()?.parse().map_err(|_| "bad array len")?;
                self.expect_sym("]")?;
                return Ok(MirTy::Array(elem, count));
            }
            self.expect_sym("]")?;
            return Ok(MirTy::Slice(elem));
        }
        if self.eat_sym("&") {
            let mutable = self.eat_ident("mut");
            let inner = Box::new(self.parse_ty()?);
            return Ok(MirTy::Ref { mutable, inner });
        }
        if self.eat_sym("*") {
            let mutable = if self.eat_ident("mut") {
                true
            } else {
                self.eat_ident("const");
                false
            };
            let inner = Box::new(self.parse_ty()?);
            return Ok(MirTy::RawPtr { mutable, inner });
        }
        if self.eat_sym("!") {
            return Ok(MirTy::Never);
        }
        if self.eat_ident("dyn") {
            let trait_name = self.expect_ident()?;
            self.expect_sym("@")?;
            let trait_id: u32 = self.expect_num()?.parse().map_err(|_| "bad trait id")?;
            let mut args = Vec::new();
            if self.eat_sym("<") {
                loop {
                    args.push(self.parse_ty()?);
                    if !self.eat_sym(",") {
                        break;
                    }
                }
                self.expect_sym(">")?;
            }
            return Ok(MirTy::Dyn {
                trait_id: zyl_sema::ty::TraitId(trait_id),
                name: trait_name,
                args,
            });
        }
        let name = self.expect_ident()?;
        let ty = match name.as_str() {
            "bool" => MirTy::Bool,
            "i8" => MirTy::I8,
            "i16" => MirTy::I16,
            "i32" => MirTy::I32,
            "int" => MirTy::Int,
            "i128" => MirTy::I128,
            "u8" => MirTy::U8,
            "u16" => MirTy::U16,
            "u32" => MirTy::U32,
            "u64" => MirTy::U64,
            "u128" => MirTy::U128,
            "float" => MirTy::Float,
            "f32" => MirTy::F32,
            "char" => MirTy::Char,
            "str" => MirTy::Str,
            "string" => MirTy::String,
            "_" => MirTy::Error,
            "fn" => {
                self.expect_sym("(")?;
                let mut params = Vec::new();
                if !self.eat_sym(")") {
                    loop {
                        params.push(self.parse_ty()?);
                        if !self.eat_sym(",") {
                            break;
                        }
                    }
                    self.expect_sym(")")?;
                }
                self.expect_sym("->")?;
                let ret = Box::new(self.parse_ty()?);
                MirTy::Fn(params, ret)
            }
            other => {
                let id = self
                    .adt_names
                    .get(other)
                    .copied()
                    .ok_or_else(|| format!("unknown ADT `{other}` in MIR text"))?;
                let mut args = Vec::new();
                if self.eat_sym("<") {
                    loop {
                        args.push(self.parse_ty()?);
                        if !self.eat_sym(",") {
                            break;
                        }
                    }
                    self.expect_sym(">")?;
                }
                MirTy::Adt {
                    id,
                    name: other.to_string(),
                    args,
                }
            }
        };
        Ok(ty)
    }
}

fn is_local_token(token: Option<&Tok>) -> bool {
    matches!(token, Some(Tok::Ident(value)) if value.starts_with('_') && value[1..].chars().all(|c| c.is_ascii_digit()) && value.len() > 1)
}

fn is_block_label(token: Option<&Tok>) -> bool {
    matches!(token, Some(Tok::Ident(value)) if value.starts_with("bb") && value.len() > 2 && value[2..].chars().all(|c| c.is_ascii_digit()))
}

fn is_terminator_start(token: Option<&Tok>) -> bool {
    matches!(token, Some(Tok::Ident(value)) if matches!(value.as_str(), "goto" | "switch" | "return" | "unreachable"))
}

fn is_binop_start(token: Option<&Tok>) -> bool {
    matches!(token, Some(Tok::Sym(value)) if matches!(value.as_str(), "+" | "-" | "*" | "/" | "%" | "<<" | ">>" | "&" | "|" | "^" | "==" | "!=" | "<" | "<=" | ">" | ">="))
}
