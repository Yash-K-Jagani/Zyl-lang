//! The Zyl lexer.
//!
//! [`lex`] turns a source string into a lossless token stream. Trivia
//! (whitespace and comments) is kept, so the formatter can reproduce the
//! input byte-for-byte, and every error is a [`zyl_common::Diagnostic`] with
//! a stable code.

pub mod lexer;
pub mod literal;
pub mod token;

pub use lexer::lex;
pub use token::{Keyword, PrimitiveType, Token, TokenKind, kind_of_ident};
