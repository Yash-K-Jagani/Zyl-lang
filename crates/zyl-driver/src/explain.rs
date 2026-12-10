//! `zyl explain <CODE>`: the diagnostic-code page, offline.
//!
//! The page is `docs/DIAGNOSTICS.md` embedded at build time, so the
//! explanation a user sees is byte-identical to the contract page in
//! the repository. Lookup finds the code's table row under its
//! section heading.

const DIAGNOSTICS_MD: &str = include_str!("../../../docs/DIAGNOSTICS.md");

/// The explanation for `code` (for example `E2002`), if the code is in
/// the contract.
pub fn explain(code: &str) -> Option<String> {
    let needle = format!("`{code}`");
    let mut heading = String::new();
    for line in DIAGNOSTICS_MD.lines() {
        if line.starts_with('#') {
            heading = line.trim_start_matches('#').trim().to_string();
        } else if line.starts_with('|') && line.contains(&needle) {
            return Some(format!("{code} — {heading}\n{line}"));
        }
    }
    None
}
