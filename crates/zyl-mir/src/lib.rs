//! zyl-mir: a typed CFG lowering of checked HIR.
//!
//! MIR is the contract between semantics and execution: explicit types,
//! explicit places, no implicit temporaries. The interpreter executes it
//! directly; LLVM codegen lowers it block by block. A textual form
//! (`print`) exists for tests and debugging only — it is not user syntax.

pub mod block;
pub mod lower;
pub mod place;
pub mod print;
pub mod ranges;
pub mod rvalue;
pub mod suspend;
pub mod ty;

pub use block::{
    AdtDef, AdtKind, BasicBlock, BlockId, FieldDef, Function, Param, ParamKind, PollInfo, Program,
    Stmt, Terminator, VTableDef, VariantDef,
};
pub use lower::{
    lower_checked, lower_checked_cached, lower_graph, lower_graph_level, lower_graph_with_cap,
};
pub use place::{LocalDef, LocalId, Place};
pub use ranges::{Interval, RangeFacts, analyze_ranges};
pub use rvalue::{BinOp, Callee, Constant, Rvalue, UnOp};
pub use suspend::{AsyncSuspends, SuspendKind, SuspendSite, analyze_suspends, poll_transform};
pub use ty::{MirTy, PayloadTy, layout_of};
