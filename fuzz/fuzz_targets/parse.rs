#![no_main]

//! Parser fuzz target: any input must parse (with diagnostics) without
//! panicking, and the lossless tree must reproduce the source.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let file = zyl_common::FileId::default();
    let (tree, _) = zyl_parser::parse(text, file);
    let rendered = tree.text(text);
    assert_eq!(rendered, text, "lossless tree must reproduce the source");
});
