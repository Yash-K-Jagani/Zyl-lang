//! Spans, source files, diagnostics and their rendering.

pub mod diagnostic;
pub mod json;
pub mod render;
pub mod source_map;
pub mod span;

pub use diagnostic::{Code, Diagnostic, Edit, Fix, Label, Severity, text_hash};
pub use source_map::{SourceFile, SourceMap};
pub use span::{FileId, Span};
