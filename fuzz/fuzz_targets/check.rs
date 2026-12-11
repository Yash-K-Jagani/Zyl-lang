#![no_main]

//! Checker fuzz target: the whole sema pipeline must return diagnostics,
//! never panic, for arbitrary UTF-8 source.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let _ = zyl_sema::check_text("<fuzz>", text);
});
