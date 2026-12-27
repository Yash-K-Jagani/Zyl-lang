//! zyl-interp: executes checked MIR directly as the differential oracle
//! for LLVM codegen.

pub mod eval;
pub mod map;
pub mod value;

pub use eval::{Interpreter, Outcome, Panic};
pub use value::Value;
