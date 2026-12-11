#![no_main]

//! Formatter fuzz target: formatting must not panic and must be
//! idempotent — formatting formatted source is a fixed point.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let file = zyl_common::FileId::default();
    let Ok(once) = zyl_fmt::format_source(text, file) else {
        return;
    };
    let twice = zyl_fmt::format_source(&once, file)
        .expect("formatted output must remain parseable");
    assert_eq!(once, twice, "formatting must be idempotent");
});
