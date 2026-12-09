//! MIR to LLVM IR, in process through the LLVM C API.
//!
//! Phase 1 links the C API, probes the pinned version and computes a data
//! layout. The MIR lowerer itself lands in Phase 4.

#[cfg(feature = "llvm")]
pub mod capi;
#[cfg(feature = "llvm")]
pub mod emit;
pub mod llvm;

pub use llvm::{PINNED_LLVM_VERSION, llvm_version};

/// The LLVM version this build links against, if codegen is enabled.
///
/// `None` means the `llvm` feature is off; the toolchain still builds and
/// `zyl doctor` says so instead of pretending.
#[cfg(not(feature = "llvm"))]
pub fn linked() -> bool {
    false
}

#[cfg(feature = "llvm")]
pub fn linked() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_is_a_major_version() {
        assert!(PINNED_LLVM_VERSION.parse::<u32>().is_ok());
    }
}
