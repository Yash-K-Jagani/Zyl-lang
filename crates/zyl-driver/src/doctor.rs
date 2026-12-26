//! `zyl doctor`: report what this build can actually do.
//!
//! Every line is measured, not assumed. If LLVM is not linked, the report says
//! so and the command exits 3 instead of claiming a working codegen backend.

use std::path::{Path, PathBuf};
use std::process::Command;

use zyl_common::json::quote;

pub const ZYL_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const TARGET: &str = env!("ZYL_TARGET");
const RUSTC_VERSION_FALLBACK: &str = env!("ZYL_RUSTC_VERSION");

pub enum Llvm {
    /// Linked in process, with the version it actually reports.
    Linked(zyl_codegen::llvm::Probe),
    /// Linked, but creating a target machine failed.
    Broken(String),
    /// Built without the `llvm` feature.
    Absent,
}

pub struct Report {
    pub rustc: String,
    pub llvm: Llvm,
    pub linker: Option<PathBuf>,
    pub clang: Option<PathBuf>,
    pub runtime: Option<PathBuf>,
}

impl Report {
    pub fn ok(&self) -> bool {
        self.linker.is_some() && matches!(self.llvm, Llvm::Linked(_))
    }
}

pub fn report() -> Report {
    let rustc =
        run_capture("rustc", &["--version"]).unwrap_or_else(|| RUSTC_VERSION_FALLBACK.to_string());
    let llvm = if zyl_codegen::linked() {
        match zyl_codegen::llvm::probe() {
            Ok(probe) => Llvm::Linked(probe),
            Err(error) => Llvm::Broken(error),
        }
    } else {
        Llvm::Absent
    };
    Report {
        rustc,
        llvm,
        linker: find_rust_lld(),
        clang: find_on_path("clang"),
        runtime: crate::link::find_runtime_archive(),
    }
}

pub fn render_human(report: &Report) -> String {
    let linker = match &report.linker {
        Some(path) => path.display().to_string(),
        None => "not found".to_string(),
    };
    let clang = match &report.clang {
        Some(path) => format!("optional (present: {})", path.display()),
        None => "optional (absent)".to_string(),
    };
    let (llvm, detail) = match &report.llvm {
        Llvm::Linked(probe) => (
            format!("{} (linked, in-process)", probe.version),
            Some(format!(
                "        target machine: {}\n        data layout:    {}",
                probe.target_triple, probe.data_layout
            )),
        ),
        Llvm::Broken(error) => (
            format!(
                "{} (linked; probe failed)",
                zyl_codegen::PINNED_LLVM_VERSION
            ),
            Some(format!("        {error}")),
        ),
        Llvm::Absent => (
            format!(
                "{} (pinned; not linked in this build)",
                zyl_codegen::PINNED_LLVM_VERSION
            ),
            None,
        ),
    };
    let mut out = format!(
        "zyl {ZYL_VERSION}\nrustc   {}\ntarget  {TARGET}\nllvm    {llvm}\n",
        report.rustc
    );
    if let Some(detail) = detail {
        out.push_str(&detail);
        out.push('\n');
    }
    let runtime = match &report.runtime {
        Some(path) => path.display().to_string(),
        None => "not found (build `zyl-runtime`)".to_string(),
    };
    out.push_str(&format!(
        "linker  {linker}\nclang   {clang}\nruntime {runtime}\n"
    ));
    out
}

pub fn render_json(report: &Report) -> String {
    let linker = match &report.linker {
        Some(path) => quote(&path.display().to_string()),
        None => "null".to_string(),
    };
    let clang = match &report.clang {
        Some(path) => quote(&path.display().to_string()),
        None => "null".to_string(),
    };
    let runtime = match &report.runtime {
        Some(path) => quote(&path.display().to_string()),
        None => "null".to_string(),
    };
    let (linked, version, target, layout, error) = match &report.llvm {
        Llvm::Linked(probe) => (
            true,
            quote(&probe.version.to_string()),
            quote(&probe.target_triple),
            quote(&probe.data_layout),
            "null".to_string(),
        ),
        Llvm::Broken(error) => (
            true,
            quote(zyl_codegen::PINNED_LLVM_VERSION),
            "null".to_string(),
            "null".to_string(),
            quote(error),
        ),
        Llvm::Absent => (
            false,
            "null".to_string(),
            "null".to_string(),
            "null".to_string(),
            "null".to_string(),
        ),
    };
    format!(
        "{{\"zyl\":{},\"rustc\":{},\"target\":{},\"llvm\":{{\"pinned\":{},\"version\":{},\"linked\":{},\"target_machine\":{},\"data_layout\":{},\"error\":{}}},\"linker\":{},\"clang\":{},\"runtime\":{}}}",
        quote(ZYL_VERSION),
        quote(&report.rustc),
        quote(TARGET),
        quote(zyl_codegen::PINNED_LLVM_VERSION),
        version,
        linked,
        target,
        layout,
        error,
        linker,
        clang,
        runtime
    )
}

fn run_capture(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if text.is_empty() { None } else { Some(text) }
}

pub fn find_rust_lld() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("ZYL_LLD").map(PathBuf::from)
        && path.is_file()
    {
        return Some(path);
    }
    if let Some(path) = find_bundled_rust_lld() {
        return Some(path);
    }
    let sysroot = run_capture("rustc", &["--print", "sysroot"])?;
    rust_lld_in_sysroot(Path::new(&sysroot), TARGET)
}

fn rust_lld_name() -> &'static str {
    if cfg!(windows) {
        "rust-lld.exe"
    } else {
        "rust-lld"
    }
}

fn find_bundled_rust_lld() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let candidate = exe.parent()?.join(rust_lld_name());
    candidate.is_file().then_some(candidate)
}

fn rust_lld_in_sysroot(sysroot: &Path, target: &str) -> Option<PathBuf> {
    let path = sysroot
        .join("lib")
        .join("rustlib")
        .join(target)
        .join("bin")
        .join(rust_lld_name());
    path.is_file().then_some(path)
}

pub fn find_on_path(name: &str) -> Option<PathBuf> {
    let file = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(&file))
        .find(|candidate| candidate.is_file())
}
