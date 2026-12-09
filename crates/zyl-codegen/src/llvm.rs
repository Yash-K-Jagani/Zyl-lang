//! In-process LLVM: the C API surface Phase 1 needs, and the probe that proves
//! it is really linked.
//!
//! LLVM is called as a library, never as a process. There is no `clang`
//! invocation, no textual IR round trip and no `llvm-config` at runtime.
//! Everything here is `unsafe` FFI wrapped behind safe functions.

use std::ffi::{CStr, CString, c_char, c_void};
use std::fmt;
use std::sync::OnceLock;

/// The major version recorded in `LLVM_VERSION`. The C API's full version is
/// allowed to have any minor and patch; the major is the ABI line.
pub const PINNED_LLVM_VERSION: &str = env!("ZYL_LLVM_PIN");

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Everything the toolchain check needs to know about the linked LLVM.
#[derive(Clone, Debug)]
pub struct Probe {
    pub version: Version,
    pub target_triple: String,
    pub data_layout: String,
}

/// The full version reported by the linked library, or `None` when the `llvm`
/// feature is off.
pub fn llvm_version() -> Option<&'static str> {
    #[cfg(feature = "llvm")]
    {
        static TEXT: OnceLock<String> = OnceLock::new();
        Some(TEXT.get_or_init(|| version().to_string()))
    }
    #[cfg(not(feature = "llvm"))]
    {
        None
    }
}

#[cfg(feature = "llvm")]
pub fn version() -> Version {
    init();
    let (mut major, mut minor, mut patch) = (0, 0, 0);
    unsafe {
        ffi::LLVMGetVersion(&mut major, &mut minor, &mut patch);
    }
    Version {
        major,
        minor,
        patch,
    }
}

/// Query the linked library once: version, default triple, and the data layout
/// the target machine computes for that triple.
#[cfg(feature = "llvm")]
pub fn probe() -> Result<Probe, String> {
    let version = version();
    let triple = default_target_triple()?;
    let data_layout = data_layout_for(&triple)?;
    Ok(Probe {
        version,
        target_triple: triple,
        data_layout,
    })
}

#[cfg(feature = "llvm")]
fn default_target_triple() -> Result<String, String> {
    init();
    unsafe {
        let raw = ffi::LLVMGetDefaultTargetTriple();
        if raw.is_null() {
            return Err("LLVMGetDefaultTargetTriple returned null".to_string());
        }
        let text = CStr::from_ptr(raw).to_string_lossy().into_owned();
        ffi::LLVMDisposeMessage(raw);
        if text.is_empty() {
            Err("LLVM reported an empty target triple".to_string())
        } else {
            Ok(text)
        }
    }
}

#[cfg(feature = "llvm")]
fn data_layout_for(triple: &str) -> Result<String, String> {
    let triple_c = CString::new(triple).map_err(|_| "target triple contains a NUL".to_string())?;
    unsafe {
        let mut target: *mut c_void = std::ptr::null_mut();
        let mut error: *mut c_char = std::ptr::null_mut();
        let failed = ffi::LLVMGetTargetFromTriple(triple_c.as_ptr(), &mut target, &mut error);
        if failed != 0 || target.is_null() {
            let message = take_message(error);
            return Err(format!("no LLVM target for `{triple}`: {message}"));
        }

        let cpu = CString::new("generic").unwrap();
        let features = CString::new("").unwrap();
        let machine = ffi::LLVMCreateTargetMachine(
            target,
            triple_c.as_ptr(),
            cpu.as_ptr(),
            features.as_ptr(),
            ffi::LLVM_CODEGEN_LEVEL_NONE,
            ffi::LLVM_RELOC_DEFAULT,
            ffi::LLVM_CODE_MODEL_DEFAULT,
        );
        if machine.is_null() {
            return Err(format!(
                "LLVM could not create a target machine for `{triple}`"
            ));
        }

        let data = ffi::LLVMCreateTargetDataLayout(machine);
        let layout = if data.is_null() {
            String::new()
        } else {
            let raw = ffi::LLVMCopyStringRepOfTargetData(data);
            let text = if raw.is_null() {
                String::new()
            } else {
                let text = CStr::from_ptr(raw).to_string_lossy().into_owned();
                ffi::LLVMDisposeMessage(raw);
                text
            };
            ffi::LLVMDisposeTargetData(data);
            text
        };
        ffi::LLVMDisposeTargetMachine(machine);

        if layout.is_empty() {
            Err(format!(
                "target machine for `{triple}` reported no data layout"
            ))
        } else {
            Ok(layout)
        }
    }
}

#[cfg(feature = "llvm")]
unsafe fn take_message(error: *mut c_char) -> String {
    if error.is_null() {
        return "no message".to_string();
    }
    // SAFETY: the caller passed a message owned by LLVM; it is copied then
    // freed exactly once.
    unsafe {
        let text = CStr::from_ptr(error).to_string_lossy().into_owned();
        ffi::LLVMDisposeMessage(error);
        text
    }
}

#[cfg(feature = "llvm")]
fn init() {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| unsafe {
        // LLVM exports per-target initializers, not the `InitializeAll*`
        // macros, so name the host architecture's four entry points. Adding a
        // new tier-1 target is one match arm.
        #[cfg(target_arch = "x86_64")]
        {
            ffi::LLVMInitializeX86TargetInfo();
            ffi::LLVMInitializeX86Target();
            ffi::LLVMInitializeX86TargetMC();
            ffi::LLVMInitializeX86AsmPrinter();
        }
        #[cfg(target_arch = "aarch64")]
        {
            ffi::LLVMInitializeAArch64TargetInfo();
            ffi::LLVMInitializeAArch64Target();
            ffi::LLVMInitializeAArch64TargetMC();
            ffi::LLVMInitializeAArch64AsmPrinter();
        }
    });
}

#[cfg(feature = "llvm")]
mod ffi {
    use std::ffi::{c_char, c_int, c_void};

    pub const LLVM_CODEGEN_LEVEL_NONE: c_int = 0;
    pub const LLVM_RELOC_DEFAULT: c_int = 0;
    pub const LLVM_CODE_MODEL_DEFAULT: c_int = 0;

    unsafe extern "C" {
        #[cfg(target_arch = "x86_64")]
        pub fn LLVMInitializeX86TargetInfo();
        #[cfg(target_arch = "x86_64")]
        pub fn LLVMInitializeX86Target();
        #[cfg(target_arch = "x86_64")]
        pub fn LLVMInitializeX86TargetMC();
        #[cfg(target_arch = "x86_64")]
        pub fn LLVMInitializeX86AsmPrinter();

        #[cfg(target_arch = "aarch64")]
        pub fn LLVMInitializeAArch64TargetInfo();
        #[cfg(target_arch = "aarch64")]
        pub fn LLVMInitializeAArch64Target();
        #[cfg(target_arch = "aarch64")]
        pub fn LLVMInitializeAArch64TargetMC();
        #[cfg(target_arch = "aarch64")]
        pub fn LLVMInitializeAArch64AsmPrinter();

        pub fn LLVMGetVersion(major: *mut u32, minor: *mut u32, patch: *mut u32);

        pub fn LLVMGetDefaultTargetTriple() -> *mut c_char;
        pub fn LLVMGetTargetFromTriple(
            triple: *const c_char,
            target: *mut *mut c_void,
            error: *mut *mut c_char,
        ) -> c_int;
        pub fn LLVMCreateTargetMachine(
            target: *mut c_void,
            triple: *const c_char,
            cpu: *const c_char,
            features: *const c_char,
            level: c_int,
            reloc: c_int,
            code_model: c_int,
        ) -> *mut c_void;
        pub fn LLVMCreateTargetDataLayout(machine: *mut c_void) -> *mut c_void;
        pub fn LLVMCopyStringRepOfTargetData(data: *mut c_void) -> *mut c_char;

        pub fn LLVMDisposeTargetMachine(machine: *mut c_void);
        pub fn LLVMDisposeTargetData(data: *mut c_void);
        pub fn LLVMDisposeMessage(message: *mut c_char);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "llvm")]
    #[test]
    fn reports_the_pinned_major_version_and_a_data_layout() {
        let probe = probe().expect("LLVM probe");
        assert_eq!(
            probe.version.major.to_string(),
            PINNED_LLVM_VERSION,
            "linked LLVM {} does not match the pin {PINNED_LLVM_VERSION}",
            probe.version
        );
        assert!(
            probe.data_layout.contains("i64:64") || probe.data_layout.contains("i32:32"),
            "unexpected data layout: {}",
            probe.data_layout
        );
        assert!(!probe.target_triple.is_empty());
        assert!(
            probe.target_triple.contains('-'),
            "unexpected target triple: {}",
            probe.target_triple
        );
    }

    #[cfg(feature = "llvm")]
    #[test]
    fn version_is_stable_across_calls() {
        assert_eq!(llvm_version(), llvm_version());
        assert!(llvm_version().is_some());
    }
}
