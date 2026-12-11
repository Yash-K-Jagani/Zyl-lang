#![no_main]

//! Lexer fuzz target: arbitrary UTF-8 input must produce tokens and
//! diagnostics, never a panic.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let _ = zyl_lexer::lex(text, zyl_common::FileId::default());
});
