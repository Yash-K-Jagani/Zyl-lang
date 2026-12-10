//! Tokens, keywords and primitive type names.

use std::fmt;

use zyl_common::Span;

/// A reserved word. `self` and `Self` are distinct.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Keyword {
    Arena,
    As,
    Break,
    Const,
    Continue,
    Crate,
    Dyn,
    Else,
    Enum,
    Extern,
    False,
    Fn,
    For,
    If,
    Impl,
    Import,
    In,
    Let,
    Loop,
    Match,
    Mod,
    Mut,
    Pub,
    Return,
    SelfValue,
    SelfType,
    Static,
    Struct,
    Trait,
    True,
    Type,
    Unchecked,
    Unsafe,
    Where,
    While,
}

impl Keyword {
    /// Every keyword, in declaration order (grammar generation, tooling).
    pub const ALL: &'static [Self] = &[
        Self::Arena,
        Self::As,
        Self::Break,
        Self::Const,
        Self::Continue,
        Self::Crate,
        Self::Dyn,
        Self::Else,
        Self::Enum,
        Self::Extern,
        Self::False,
        Self::Fn,
        Self::For,
        Self::If,
        Self::Impl,
        Self::Import,
        Self::In,
        Self::Let,
        Self::Loop,
        Self::Match,
        Self::Mod,
        Self::Mut,
        Self::Pub,
        Self::Return,
        Self::SelfValue,
        Self::SelfType,
        Self::Static,
        Self::Struct,
        Self::Trait,
        Self::True,
        Self::Type,
        Self::Unchecked,
        Self::Unsafe,
        Self::Where,
        Self::While,
    ];

    pub fn from_ident(text: &str) -> Option<Self> {
        Some(match text {
            "arena" => Self::Arena,
            "as" => Self::As,
            "break" => Self::Break,
            "const" => Self::Const,
            "continue" => Self::Continue,
            "crate" => Self::Crate,
            "dyn" => Self::Dyn,
            "else" => Self::Else,
            "enum" => Self::Enum,
            "extern" => Self::Extern,
            "false" => Self::False,
            "fn" => Self::Fn,
            "for" => Self::For,
            "if" => Self::If,
            "impl" => Self::Impl,
            "import" => Self::Import,
            "in" => Self::In,
            "let" => Self::Let,
            "loop" => Self::Loop,
            "match" => Self::Match,
            "mod" => Self::Mod,
            "mut" => Self::Mut,
            "pub" => Self::Pub,
            "return" => Self::Return,
            "self" => Self::SelfValue,
            "Self" => Self::SelfType,
            "static" => Self::Static,
            "struct" => Self::Struct,
            "trait" => Self::Trait,
            "true" => Self::True,
            "type" => Self::Type,
            "unchecked" => Self::Unchecked,
            "unsafe" => Self::Unsafe,
            "where" => Self::Where,
            "while" => Self::While,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Arena => "arena",
            Self::As => "as",
            Self::Break => "break",
            Self::Const => "const",
            Self::Continue => "continue",
            Self::Crate => "crate",
            Self::Dyn => "dyn",
            Self::Else => "else",
            Self::Enum => "enum",
            Self::Extern => "extern",
            Self::False => "false",
            Self::Fn => "fn",
            Self::For => "for",
            Self::If => "if",
            Self::Impl => "impl",
            Self::Import => "import",
            Self::In => "in",
            Self::Let => "let",
            Self::Loop => "loop",
            Self::Match => "match",
            Self::Mod => "mod",
            Self::Mut => "mut",
            Self::Pub => "pub",
            Self::Return => "return",
            Self::SelfValue => "self",
            Self::SelfType => "Self",
            Self::Static => "static",
            Self::Struct => "struct",
            Self::Trait => "trait",
            Self::True => "true",
            Self::Type => "type",
            Self::Unchecked => "unchecked",
            Self::Unsafe => "unsafe",
            Self::Where => "where",
            Self::While => "while",
        }
    }
}

impl fmt::Display for Keyword {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A primitive type name. These are keywords, not identifiers, so they can
/// never be shadowed.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum PrimitiveType {
    Int,
    Float,
    Char,
    Bool,
    Str,
    String,
    I8,
    I16,
    I32,
    I64,
    I128,
    U8,
    U16,
    U32,
    U64,
    U128,
    F32,
    F64,
}

impl PrimitiveType {
    /// Every primitive type name, in declaration order.
    pub const ALL: &'static [Self] = &[
        Self::Int,
        Self::Float,
        Self::Char,
        Self::Bool,
        Self::Str,
        Self::String,
        Self::I8,
        Self::I16,
        Self::I32,
        Self::I64,
        Self::I128,
        Self::U8,
        Self::U16,
        Self::U32,
        Self::U64,
        Self::U128,
        Self::F32,
        Self::F64,
    ];

    pub fn from_ident(text: &str) -> Option<Self> {
        Some(match text {
            "int" => Self::Int,
            "float" => Self::Float,
            "char" => Self::Char,
            "bool" => Self::Bool,
            "str" => Self::Str,
            "string" => Self::String,
            "i8" => Self::I8,
            "i16" => Self::I16,
            "i32" => Self::I32,
            "i64" => Self::I64,
            "i128" => Self::I128,
            "u8" => Self::U8,
            "u16" => Self::U16,
            "u32" => Self::U32,
            "u64" => Self::U64,
            "u128" => Self::U128,
            "f32" => Self::F32,
            "f64" => Self::F64,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Int => "int",
            Self::Float => "float",
            Self::Char => "char",
            Self::Bool => "bool",
            Self::Str => "str",
            Self::String => "string",
            Self::I8 => "i8",
            Self::I16 => "i16",
            Self::I32 => "i32",
            Self::I64 => "i64",
            Self::I128 => "i128",
            Self::U8 => "u8",
            Self::U16 => "u16",
            Self::U32 => "u32",
            Self::U64 => "u64",
            Self::U128 => "u128",
            Self::F32 => "f32",
            Self::F64 => "f64",
        }
    }
}

impl fmt::Display for PrimitiveType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What a token is. Trivia tokens are part of the token stream so the
/// formatter can reproduce the input byte-for-byte.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum TokenKind {
    // Trivia.
    Whitespace,
    LineComment,
    BlockComment,
    DocComment,

    // Names.
    Ident,
    Keyword(Keyword),
    Primitive(PrimitiveType),
    /// A loop label such as `'outer`. Zyl has no lifetimes, so `'name` is
    /// always a label.
    Label,

    // Literals.
    Int,
    Float,
    Char,
    Str,
    RawStr,
    ByteStr,

    // Delimiters.
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Comma,
    Semi,
    Colon,
    ColonColon,
    Dot,
    DotDot,
    DotDotEq,
    Arrow,
    FatArrow,

    // Operators.
    Eq,
    EqEq,
    Bang,
    BangEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    PercentEq,
    Amp,
    AmpAmp,
    AmpEq,
    Pipe,
    PipePipe,
    PipeEq,
    Caret,
    CaretEq,
    Tilde,
    Shl,
    Shr,
    ShlEq,
    ShrEq,
    Question,
    At,
    Hash,
    Dollar,
    Backslash,

    /// A byte that starts no token. It is kept so the tree is lossless; a
    /// diagnostic accompanies it.
    Unknown,
    /// The only zero-width token. Always last.
    Eof,
}

impl TokenKind {
    pub fn is_trivia(self) -> bool {
        matches!(
            self,
            Self::Whitespace | Self::LineComment | Self::BlockComment | Self::DocComment
        )
    }

    pub fn is_comment(self) -> bool {
        matches!(
            self,
            Self::LineComment | Self::BlockComment | Self::DocComment
        )
    }

    /// The literal spelling of a punctuation token, or `None`.
    pub fn symbol(self) -> Option<&'static str> {
        Some(match self {
            Self::LParen => "(",
            Self::RParen => ")",
            Self::LBrace => "{",
            Self::RBrace => "}",
            Self::LBracket => "[",
            Self::RBracket => "]",
            Self::Comma => ",",
            Self::Semi => ";",
            Self::Colon => ":",
            Self::ColonColon => "::",
            Self::Dot => ".",
            Self::DotDot => "..",
            Self::DotDotEq => "..=",
            Self::Arrow => "->",
            Self::FatArrow => "=>",
            Self::Eq => "=",
            Self::EqEq => "==",
            Self::Bang => "!",
            Self::BangEq => "!=",
            Self::Lt => "<",
            Self::LtEq => "<=",
            Self::Gt => ">",
            Self::GtEq => ">=",
            Self::Plus => "+",
            Self::Minus => "-",
            Self::Star => "*",
            Self::Slash => "/",
            Self::Percent => "%",
            Self::PlusEq => "+=",
            Self::MinusEq => "-=",
            Self::StarEq => "*=",
            Self::SlashEq => "/=",
            Self::PercentEq => "%=",
            Self::Amp => "&",
            Self::AmpAmp => "&&",
            Self::AmpEq => "&=",
            Self::Pipe => "|",
            Self::PipePipe => "||",
            Self::PipeEq => "|=",
            Self::Caret => "^",
            Self::CaretEq => "^=",
            Self::Tilde => "~",
            Self::Shl => "<<",
            Self::Shr => ">>",
            Self::ShlEq => "<<=",
            Self::ShrEq => ">>=",
            Self::Question => "?",
            Self::At => "@",
            Self::Hash => "#",
            Self::Dollar => "$",
            Self::Backslash => "\\",
            _ => return None,
        })
    }

    /// A short human name for diagnostics.
    pub fn describe(self) -> &'static str {
        match self {
            Self::Ident => "identifier",
            Self::Label => "label",
            Self::Int => "integer literal",
            Self::Float => "float literal",
            Self::Char => "character literal",
            Self::Str => "string literal",
            Self::RawStr => "raw string literal",
            Self::ByteStr => "byte string literal",
            Self::Eof => "end of file",
            Self::Unknown => "unknown character",
            _ => "token",
        }
    }
}

/// One token and its byte span. The text is `&source[span.start..span.end]`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

impl Token {
    pub fn new(kind: TokenKind, span: Span) -> Self {
        Self { kind, span }
    }

    pub fn text<'a>(&self, source: &'a str) -> &'a str {
        &source[self.span.start as usize..self.span.end as usize]
    }
}

/// The `kind` of the token spelled exactly `text`, ignoring trivia.
pub fn kind_of_ident(text: &str) -> TokenKind {
    if let Some(keyword) = Keyword::from_ident(text) {
        TokenKind::Keyword(keyword)
    } else if let Some(primitive) = PrimitiveType::from_ident(text) {
        TokenKind::Primitive(primitive)
    } else {
        TokenKind::Ident
    }
}
