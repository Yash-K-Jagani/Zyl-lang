use std::path::Path;

/// Every prefix of every corpus input, through the full checker and the
/// diagnostic renderer, must produce a `Result`, never a panic. The
/// compiler is allowed to accept or reject malformed input; it is not
/// allowed to die, and every diagnostic it emits must render.
#[test]
fn every_prefix_of_every_input_returns_a_result() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let mut checked = 0usize;

    for entry in std::fs::read_dir(&root).expect("read corpus root") {
        let case = entry.expect("read entry").path();
        let input = case.join("input.zyl");
        if !input.is_file() {
            continue;
        }
        let text = std::fs::read_to_string(&input).expect("read corpus input");
        for (offset, _) in text
            .char_indices()
            .chain(std::iter::once((text.len(), '\0')))
        {
            let prefix = &text[..offset];
            let (map, diagnostics) = zyl_driver::check::check_source("prefix.zyl", prefix);
            for diagnostic in &diagnostics {
                let _ = zyl_common::render::render_human(diagnostic, &map);
            }
            checked += 1;
        }
    }

    assert!(checked > 100, "the corpus has too few inputs: {checked}");
}
