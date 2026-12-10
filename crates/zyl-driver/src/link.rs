//! Linking: rust-lld plus the runtime archive. `clang` is never required
//! and only used when a flag explicitly asks for the sanitizer path.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::doctor::{TARGET, find_rust_lld};

/// The runtime archive (`libzyl_runtime.a` / `zyl_runtime.lib`), located
/// next to the `zyl` binary (staged by the driver build script), under
/// `ZYL_RUNTIME_DIR`, in `deps/`, or in the workspace target directory
/// during development.
pub fn find_runtime_archive() -> Option<PathBuf> {
    let names = ["libzyl_runtime.a", "zyl_runtime.lib"];
    if let Ok(dir) = std::env::var("ZYL_RUNTIME_DIR") {
        for name in names {
            let candidate = PathBuf::from(&dir).join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        // Walk ancestors: covers installed layouts (next to the binary),
        // cargo's target/debug/deps (test binaries), and
        // target/debug/build/<crate>/<hash>/out (build-script-adjacent
        // test binaries).
        let mut current: Option<&Path> = Some(dir);
        for _ in 0..6 {
            let Some(dir) = current else { break };
            for name in names {
                for candidate in [
                    dir.join(name),
                    dir.join("deps").join(name),
                    // Packaged layout: bin/zyl + lib/libzyl_runtime.a.
                    dir.join("..").join("lib").join(name),
                ] {
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
            }
            current = dir.parent();
        }
    }
    None
}

fn sysroot() -> Option<PathBuf> {
    let output = Command::new("rustc")
        .args(["--print", "sysroot"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(PathBuf::from(
        String::from_utf8_lossy(&output.stdout).trim().to_string(),
    ))
}

fn run_command(program: &Path, args: &[String]) -> Result<(), String> {
    let mut command = Command::new(program);
    command.args(args);
    // Reproducible links: pin the PE/ELF timestamp unless the user
    // already chose an epoch (SOURCE_DATE_EPOCH convention).
    if std::env::var_os("SOURCE_DATE_EPOCH").is_none() {
        command.env("SOURCE_DATE_EPOCH", "0");
    }
    let output = command
        .output()
        .map_err(|error| format!("cannot run `{}`: {error}", program.display()))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "linker failed ({}):\n{}{}",
            program.display(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ))
    }
}

/// Link `object` + runtime archive into `out` with rust-lld.
pub fn link(object: &Path, out: &Path) -> Result<(), String> {
    let runtime = find_runtime_archive().ok_or_else(|| {
        "cannot find the zyl runtime archive (`libzyl_runtime.a`); \
         build it with `cargo build -p zyl-runtime` or set ZYL_RUNTIME_DIR"
            .to_string()
    })?;
    let lld = find_rust_lld()
        .ok_or_else(|| "cannot find `rust-lld` in the active Rust toolchain".to_string())?;

    if cfg!(windows) {
        link_windows(&lld, object, &runtime, out)
    } else {
        link_unix(&lld, object, &runtime, out)
    }
}

/// Whether a native link is possible on this host (Linux ld.lld path, or
/// a gcc driver on Windows-gnu, or rust-lld COFF on Windows-msvc).
pub fn native_link_available() -> bool {
    if cfg!(not(windows)) {
        return find_rust_lld().is_some();
    }
    if TARGET.contains("gnu") {
        return find_gcc_driver().is_some();
    }
    // MSVC flavor needs the import libraries from LIB (vcvarsall); CI
    // runners without a developer shell skip the native differential.
    std::env::var("LIB").is_ok() && find_rust_lld().is_some()
}

fn find_gcc_driver() -> Option<PathBuf> {
    if let Ok(cc) = std::env::var("CC") {
        let path = PathBuf::from(&cc);
        if path.is_file() {
            return Some(path);
        }
    }
    crate::doctor::find_on_path("x86_64-w64-mingw32-gcc")
        .or_else(|| crate::doctor::find_on_path("gcc"))
}

fn link_windows_gcc(gcc: &Path, object: &Path, runtime: &Path, out: &Path) -> Result<(), String> {
    // The GNU toolchain's own driver (what rustc uses for this target):
    // it supplies crtbegin/crtend and the MinGW startup objects that a
    // bare lld invocation cannot recreate from the Rust sysroot alone.
    let mut args: Vec<String> = vec![
        object.display().to_string(),
        runtime.display().to_string(),
        "-o".to_string(),
        out.display().to_string(),
    ];
    for lib in [
        "kernel32",
        "ntdll",
        "user32",
        "advapi32",
        "shell32",
        "userenv",
        "ws2_32",
        "bcrypt",
        "secur32",
        "dbghelp",
        "synchronization",
        "ole32",
        "uuid",
        "comctl32",
        "pthread",
        "m",
    ] {
        args.push(format!("-l{lib}"));
    }
    run_command(gcc, &args)
}

fn link_windows(lld: &Path, object: &Path, runtime: &Path, out: &Path) -> Result<(), String> {
    if TARGET.contains("gnu")
        && let Some(gcc) = find_gcc_driver()
    {
        return link_windows_gcc(&gcc, object, runtime, out);
    }
    if TARGET.contains("msvc") {
        // COFF flavor with the import libraries named by LIB (set up by
        // vcvarsall in a developer shell) or the Windows SDK defaults.
        let mut args: Vec<String> = vec![
            "-flavor".to_string(),
            "link".to_string(),
            object.display().to_string(),
            runtime.display().to_string(),
            format!("/OUT:{}", out.display()),
            "/ENTRY:mainCRTStartup".to_string(),
        ];
        if let Ok(lib_env) = std::env::var("LIB") {
            for dir in lib_env.split(';').filter(|dir| !dir.is_empty()) {
                args.push(format!("/LIBPATH:{dir}"));
            }
        }
        for lib in [
            "ucrt.lib",
            "msvcrt.lib",
            "kernel32.lib",
            "user32.lib",
            "advapi32.lib",
            "shell32.lib",
            "ws2_32.lib",
            "bcrypt.lib",
            "dbghelp.lib",
        ] {
            args.push(lib.to_string());
        }
        return run_command(lld, &args);
    }
    let root = sysroot().ok_or("cannot determine the Rust sysroot")?;
    let self_contained = root
        .join("lib")
        .join("rustlib")
        .join(TARGET)
        .join("lib")
        .join("self-contained");
    let mut args: Vec<String> = vec![
        "-flavor".to_string(),
        "gnu".to_string(),
        object.display().to_string(),
        runtime.display().to_string(),
        "-o".to_string(),
        out.display().to_string(),
        "-e".to_string(),
        "main".to_string(),
    ];
    if self_contained.is_dir() {
        // GNU-style link against the toolchain's MinGW runtime.
        args.push(format!("-L{}", self_contained.display()));
        for lib in [
            "mingw32",
            "mingwex",
            "msvcrt",
            "gcc_eh",
            "gcc",
            "kernel32",
            "ntdll",
            "user32",
            "advapi32",
            "shell32",
            "userenv",
            "ws2_32",
            "bcrypt",
            "secur32",
            "dbghelp",
            "synchronization",
            "ole32",
            "uuid",
            "comctl32",
        ] {
            args.push(format!("-l{lib}"));
        }
    } else if let Ok(lib_env) = std::env::var("LIB") {
        // MSVC-style link using the import libraries on LIB.
        for dir in lib_env.split(';').filter(|dir| !dir.is_empty()) {
            args.push(format!("-LIBPATH:{dir}"));
        }
        for lib in [
            "ucrt.lib",
            "msvcrt.lib",
            "kernel32.lib",
            "user32.lib",
            "advapi32.lib",
            "shell32.lib",
            "ws2_32.lib",
            "bcrypt.lib",
            "dbghelp.lib",
        ] {
            args.push(lib.to_string());
        }
    } else {
        return Err(
            "no Windows import libraries found (set LIB, or use a GNU Rust toolchain)".to_string(),
        );
    }
    run_command(lld, &args)
}

fn link_unix(lld: &Path, object: &Path, runtime: &Path, out: &Path) -> Result<(), String> {
    let mut args: Vec<String> = vec![
        "-flavor".to_string(),
        "gnu".to_string(),
        object.display().to_string(),
        runtime.display().to_string(),
        "-o".to_string(),
        out.display().to_string(),
        "-e".to_string(),
        "main".to_string(),
    ];
    // CRT startup objects live in the libc development directories.
    for dir in [
        "/usr/lib/x86_64-linux-gnu",
        "/lib/x86_64-linux-gnu",
        "/usr/lib",
        "/lib",
        "/usr/lib/aarch64-linux-gnu",
        "/lib/aarch64-linux-gnu",
    ] {
        let path = Path::new(dir);
        if path.is_dir() {
            args.push(format!("-L{dir}"));
            for crt in ["crt1.o", "crti.o", "crtn.o"] {
                let candidate = path.join(crt);
                if candidate.is_file() {
                    args.push(candidate.display().to_string());
                }
            }
        }
    }
    if Path::new("/lib64/ld-linux-x86-64.so.2").exists() {
        args.push("-dynamic-linker".to_string());
        args.push("/lib64/ld-linux-x86-64.so.2".to_string());
    } else if Path::new("/lib/ld-linux-aarch64.so.1").exists() {
        args.push("-dynamic-linker".to_string());
        args.push("/lib/ld-linux-aarch64.so.1".to_string());
    }
    args.push("-lc".to_string());
    args.push("-lm".to_string());
    args.push("-ldl".to_string());
    args.push("-lpthread".to_string());
    run_command(lld, &args)
}

/// Link with `clang` (only for `--sanitize` / `--linker=clang` paths).
pub fn link_with_clang(
    clang: &Path,
    object: &Path,
    out: &Path,
    extra: &[String],
) -> Result<(), String> {
    let runtime = find_runtime_archive()
        .ok_or_else(|| "cannot find the zyl runtime archive (`libzyl_runtime.a`)".to_string())?;
    let mut args: Vec<String> = vec![
        object.display().to_string(),
        runtime.display().to_string(),
        "-o".to_string(),
        out.display().to_string(),
    ];
    args.extend(extra.iter().cloned());
    run_command(clang, &args)
}
