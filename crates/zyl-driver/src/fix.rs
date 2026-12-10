//! Structured-fix application (`zyl fix`).
//!
//! A fix is applied only when the text at every edit span still equals
//! the expected text the diagnostic was computed from — both the bytes
//! and their hash are checked, so a file edited since the check ran is
//! refused rather than corrupted. Overlapping edits are refused.

use zyl_common::{Fix, text_hash};

/// Apply `fix` to `text`, validating every edit against `text` first.
pub fn apply_fix(text: &str, fix: &Fix) -> Result<String, String> {
    let mut edits: Vec<&zyl_common::Edit> = fix.edits.iter().collect();
    edits.sort_by_key(|edit| edit.span.start);
    let mut previous_end = 0u32;
    for (index, edit) in edits.iter().enumerate() {
        let (start, end) = (edit.span.start as usize, edit.span.end as usize);
        if start > end || end > text.len() {
            return Err(format!(
                "edit {} span {start}..{end} is outside the file ({} bytes)",
                index + 1,
                text.len()
            ));
        }
        if index > 0 && start < previous_end as usize {
            return Err(format!("edit {} overlaps an earlier edit", index + 1));
        }
        previous_end = edit.span.end;
        if !text.is_char_boundary(start) || !text.is_char_boundary(end) {
            return Err(format!(
                "edit {} span {start}..{end} is not on a character boundary",
                index + 1
            ));
        }
        let current = &text[start..end];
        if current != edit.expected || text_hash(current) != text_hash(&edit.expected) {
            return Err(format!(
                "edit {} expected `{}`, found `{}` (file changed since the check?)",
                index + 1,
                edit.expected,
                current
            ));
        }
    }
    let mut out = text.to_string();
    for edit in edits.into_iter().rev() {
        let (start, end) = (edit.span.start as usize, edit.span.end as usize);
        out.replace_range(start..end, &edit.replacement);
    }
    Ok(out)
}
