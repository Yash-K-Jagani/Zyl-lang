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
    // The MSVC linker path needs the runtime built by the MSVC
    // toolchain; the GNU archive cannot satisfy its unwinder/CRT.
    let msvc = cfg!(windows)
        && matches!(
            std::env::var("ZYL_LINKER").as_deref(),
            Ok("msvc" | "lld-link")
        );
    let names: &[&str] = if msvc {
        &["zyl_runtime.lib", "libzyl_runtime.a"]
    } else {
        &["libzyl_runtime.a", "zyl_runtime.lib"]
    };
    find_runtime_archive_named(names)
}

fn find_runtime_archive_named(names: &[&str]) -> Option<PathBuf> {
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

/// Extra link inputs from `ZYL_LINK_LIBS` (path-list separated; the
/// `--link-lib` flags set it): project-built libraries (`.a`/`.lib`
/// archives or `.dll`/`.so` shared objects) linked after the runtime
/// archive. Missing entries are an error, not a silent skip.
pub fn extra_link_libs() -> Result<Vec<PathBuf>, String> {
    let Ok(value) = std::env::var("ZYL_LINK_LIBS") else {
        return Ok(Vec::new());
    };
    if value.trim().is_empty() {
        return Ok(Vec::new());
    }
    let libs: Vec<PathBuf> = std::env::split_paths(&value).collect();
    for lib in &libs {
        if !lib.is_file() {
            return Err(format!(
                "link input `{}` does not exist (from --link-lib / ZYL_LINK_LIBS)",
                lib.display()
            ));
        }
    }
    Ok(libs)
}

/// Link `object` + runtime archive into `out` with rust-lld. When
/// `strip` is set (release builds without `--debug-info`), symbols and
/// DWARF are left out of the binary: the runtime archive's objects carry
/// megabytes of std debug sections that otherwise inflate every output.
pub fn link(object: &Path, out: &Path, strip: bool) -> Result<(), String> {
    let runtime = find_runtime_archive().ok_or_else(|| {
        "cannot find the zyl runtime archive (`libzyl_runtime.a`); \
         build it with `cargo build -p zyl-runtime --features crt-main` or set ZYL_RUNTIME_DIR"
            .to_string()
    })?;
    let lld = find_rust_lld()
        .ok_or_else(|| "cannot find `rust-lld` in the active Rust toolchain".to_string())?;
    let extras = extra_link_libs()?;

    if cfg!(windows) {
        link_windows(&lld, object, &runtime, out, strip, &extras)
    } else {
        link_unix(&lld, object, &runtime, out, strip, &extras)
    }
}

/// Whether a native link is possible on this host: the Linux ld.lld
/// path, a gcc driver, or rust-lld with the toolchain's own CRT.
pub fn native_link_available() -> bool {
    if cfg!(not(windows)) {
        return find_rust_lld().is_some();
    }
    if TARGET.contains("gnu") {
        return find_gcc_driver().is_some() || gnu_crt_dir().is_some();
    }
    // MSVC flavor can discover the import libraries through vswhere
    // without a developer shell.
    find_rust_lld().is_some() && (!find_msvc_lib_dirs().is_empty() || std::env::var("LIB").is_ok())
}

/// The `rust-mingw` component's `self-contained` directory: crt2.o plus
/// the MinGW import libraries, enough to link without an external gcc.
fn gnu_crt_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("ZYL_CRT_DIR") {
        let path = PathBuf::from(dir);
        if path.join("crt2.o").is_file() {
            return Some(path);
        }
    }
    let mut candidates = Vec::new();
    if let Some(root) = sysroot() {
        candidates.push(
            root.join("lib")
                .join("rustlib")
                .join(TARGET)
                .join("lib")
                .join("self-contained"),
        );
    }
    // Packaged layout: lib/zyl-crt next to the runtime archive.
    if let Some(dir) =
        find_runtime_archive().and_then(|archive| archive.parent().map(|dir| dir.join("zyl-crt")))
    {
        candidates.push(dir);
    }
    candidates
        .into_iter()
        .find(|path| path.join("crt2.o").is_file())
}

/// MSVC library directories discovered through vswhere (VC tools + the
/// Windows SDK), for toolchains without a developer prompt.
fn find_msvc_lib_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(lib_env) = std::env::var("LIB") {
        for dir in lib_env.split(';').filter(|dir| !dir.is_empty()) {
            dirs.push(PathBuf::from(dir));
        }
    }
    let vswhere = PathBuf::from(
        std::env::var("ProgramFiles(x86)")
            .unwrap_or_else(|_| "C:\\Program Files (x86)".to_string()),
    )
    .join("Microsoft Visual Studio")
    .join("Installer")
    .join("vswhere.exe");
    if vswhere.is_file() {
        let output = Command::new(&vswhere)
            .args([
                "-latest",
                "-products",
                "*",
                "-requires",
                "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
                "-property",
                "installationPath",
            ])
            .output();
        if let Ok(output) = output
            && output.status.success()
        {
            let install = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !install.is_empty() {
                let tools = PathBuf::from(&install)
                    .join("VC")
                    .join("Tools")
                    .join("MSVC");
                if let Ok(entries) = std::fs::read_dir(&tools) {
                    for entry in entries.flatten() {
                        let lib = entry.path().join("lib").join("x64");
                        if lib.is_dir() {
                            dirs.push(lib);
                        }
                    }
                }
            }
        }
    }
    for sdk in [
        PathBuf::from(
            std::env::var("ProgramFiles(x86)")
                .unwrap_or_else(|_| "C:\\Program Files (x86)".to_string()),
        )
        .join("Windows Kits")
        .join("10")
        .join("Lib"),
        PathBuf::from(r"C:\Program Files\Windows Kits\10\Lib"),
    ] {
        if let Ok(entries) = std::fs::read_dir(&sdk) {
            for entry in entries.flatten() {
                for part in ["ucrt", "um"] {
                    let dir = entry.path().join(part).join("x64");
                    if dir.is_dir() {
                        dirs.push(dir);
                    }
                }
            }
        }
    }
    dirs
}

fn find_gcc_driver() -> Option<PathBuf> {
    for variable in ["ZYL_CC", "CC"] {
        if let Ok(cc) = std::env::var(variable) {
            let path = PathBuf::from(&cc);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    crate::doctor::find_on_path("x86_64-w64-mingw32-gcc")
        .or_else(|| crate::doctor::find_on_path("gcc"))
        .or_else(|| {
            // Common install roots that scoop/msys users forget to put on
            // a plain process's PATH.
            [
                "C:\\msys64\\mingw64\\bin\\gcc.exe",
                "C:\\mingw64\\bin\\gcc.exe",
            ]
            .into_iter()
            .map(PathBuf::from)
            .find(|candidate| candidate.is_file())
        })
}

fn link_windows_gcc(
    gcc: &Path,
    object: &Path,
    runtime: &Path,
    out: &Path,
    strip: bool,
    extras: &[PathBuf],
) -> Result<(), String> {
    // The GNU toolchain's own driver (what rustc uses for this target):
    // it supplies crtbegin/crtend and the MinGW startup objects that a
    // bare lld invocation cannot recreate from the Rust sysroot alone.
    let mut args: Vec<String> = vec![
        object.display().to_string(),
        runtime.display().to_string(),
        "-o".to_string(),
        out.display().to_string(),
    ];
    if strip {
        args.push("-s".to_string());
    }
    for extra in extras {
        args.push(extra.display().to_string());
    }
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

fn link_windows(
    lld: &Path,
    object: &Path,
    runtime: &Path,
    out: &Path,
    strip: bool,
    extras: &[PathBuf],
) -> Result<(), String> {
    let choice = std::env::var("ZYL_LINKER").unwrap_or_else(|_| "auto".to_string());
    match choice.as_str() {
        "gcc" | "cc" => {
            let gcc = find_gcc_driver().ok_or_else(|| {
                "ZYL_LINKER=gcc but no gcc driver was found (set ZYL_CC)".to_string()
            })?;
            return link_windows_gcc(&gcc, object, runtime, out, strip, extras);
        }
        "gnu-lld" | "lld" => return link_windows_gnu_lld(lld, object, runtime, out, strip, extras),
        "msvc" | "lld-link" => return link_windows_msvc(lld, object, runtime, out, strip, extras),
        _ => {}
    }
    if TARGET.contains("gnu") {
        if let Some(gcc) = find_gcc_driver() {
            return link_windows_gcc(&gcc, object, runtime, out, strip, extras);
        }
        // No gcc: rust-lld with the rust-mingw component's own CRT.
        return link_windows_gnu_lld(lld, object, runtime, out, strip, extras);
    }
    link_windows_msvc(lld, object, runtime, out, strip, extras)
}

/// Link a console PE with rust-lld's GNU flavor and the toolchain's
/// `self-contained` CRT (crt2.o + import libraries). This is the
/// no-gcc fallback on windows-gnu: `rustup component add rust-mingw`
/// supplies everything the linker needs.
fn link_windows_gnu_lld(
    lld: &Path,
    object: &Path,
    runtime: &Path,
    out: &Path,
    strip: bool,
    extras: &[PathBuf],
) -> Result<(), String> {
    let crt = gnu_crt_dir().ok_or_else(|| {
        "cannot link natively: no gcc driver and no bundled CRT. Run \
         `rustup component add rust-mingw`, or set ZYL_CRT_DIR to a directory \
         containing crt2.o and the MinGW import libraries."
            .to_string()
    })?;
    let mut args: Vec<String> = vec![
        "-flavor".to_string(),
        "gnu".to_string(),
        // The default emulation is 32-bit pe; name the target's so COFF
        // objects are accepted.
        "-m".to_string(),
        pe_emulation(),
        object.display().to_string(),
        runtime.display().to_string(),
        crt.join("crt2.o").display().to_string(),
        "-o".to_string(),
        out.display().to_string(),
        "-e".to_string(),
        "mainCRTStartup".to_string(),
        format!("-L{}", crt.display()),
    ];
    if strip {
        args.push("--strip-all".to_string());
    }
    for extra in extras {
        args.push(extra.display().to_string());
    }
    for lib in [
        "mingw32",
        "mingwex",
        "msvcrt",
        "gcc_eh",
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
    run_command(lld, &args)
}

/// The `ld` emulation for this target's PE object format.
fn pe_emulation() -> String {
    let arch = TARGET.split('-').next().unwrap_or("x86_64");
    match arch {
        "x86_64" => "i386pep".to_string(),
        "aarch64" => "arm64pe".to_string(),
        "i686" | "i586" => "i386pe".to_string(),
        other => format!("{other}pe"),
    }
}

/// Link COFF with rust-lld's link flavor, discovering MSVC and Windows
/// SDK import libraries through vswhere when LIB is not set.
fn link_windows_msvc(
    lld: &Path,
    object: &Path,
    runtime: &Path,
    out: &Path,
    strip: bool,
    extras: &[PathBuf],
) -> Result<(), String> {
    // The MSVC linker cannot consume the GNU-built runtime (different
    // unwinder/main symbols and import libraries). Prefer a `.lib` built
    // by the MSVC toolchain and fail with instructions instead of a wall
    // of undefined symbols.
    let mut runtime_path = runtime.to_path_buf();
    if runtime_path.extension().and_then(|ext| ext.to_str()) == Some("a") {
        // Cargo names the MSVC archive `zyl_runtime.lib` (no `lib`
        // prefix), unlike the GNU `libzyl_runtime.a`.
        let lib = runtime_path.with_file_name("zyl_runtime.lib");
        if lib.is_file() {
            runtime_path = lib;
        } else {
            return Err(format!(
                "ZYL_LINKER=msvc needs a runtime archive built by the MSVC \
                 toolchain, but found the GNU-built `{}`. Build it with \
                 `cargo +stable-x86_64-pc-windows-msvc build -p zyl-runtime --features crt-main`, \
                 set ZYL_RUNTIME_DIR to a directory containing \
                 `zyl_runtime.lib`, or use ZYL_LINKER=gnu-lld.",
                runtime.display()
            ));
        }
    }
    let dirs = find_msvc_lib_dirs();
    if dirs.is_empty() {
        return Err(
            "cannot link natively: no MSVC/Windows SDK import libraries found. \
             Install the Visual Studio C++ Build Tools, run from a developer \
             prompt, or set LIB."
                .to_string(),
        );
    }
    let mut args: Vec<String> = vec![
        "-flavor".to_string(),
        "link".to_string(),
        object.display().to_string(),
        runtime_path.display().to_string(),
        format!("/OUT:{}", out.display()),
        "/ENTRY:mainCRTStartup".to_string(),
        "/SUBSYSTEM:CONSOLE".to_string(),
        "/NOLOGO".to_string(),
    ];
    if strip {
        args.push("/DEBUG:NONE".to_string());
    }
    for extra in extras {
        args.push(extra.display().to_string());
    }
    for dir in &dirs {
        args.push(format!("/LIBPATH:{}", dir.display()));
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
        "synchronization.lib",
        "ntdll.lib",
        "userenv.lib",
        "secur32.lib",
        "ole32.lib",
        "uuid.lib",
    ] {
        args.push(lib.to_string());
    }
    run_command(lld, &args)
}

fn link_unix(
    lld: &Path,
    object: &Path,
    runtime: &Path,
    out: &Path,
    strip: bool,
    extras: &[PathBuf],
) -> Result<(), String> {
    let mut args: Vec<String> = vec![
        "-flavor".to_string(),
        "gnu".to_string(),
        object.display().to_string(),
        runtime.display().to_string(),
        "-o".to_string(),
        out.display().to_string(),
        // No `-e main`: crt1.o's `_start` must run first to set up
        // argc/argv/envp and call `__libc_start_main` (init_array,
        // TLS). Entering `main` directly segfaults before user code.
    ];
    if strip {
        args.push("--strip-all".to_string());
    }
    if !extras.is_empty() {
        for extra in extras {
            args.push(extra.display().to_string());
        }
        // Extra shared objects usually sit next to the executable (the
        // --link-lib use case); find them there at runtime.
        args.push("--rpath=$ORIGIN".to_string());
    }
    // CRT startup objects live in the libc development directories.
    // Take them from the first matching directory only: on
    // usr-merged systems `/lib` is a symlink to `/usr/lib`, and
    // adding the same objects twice is a duplicate-symbol error.
    // `-L` entries are deduped by canonical path for the same reason.
    let mut seen_dirs: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    let mut search_dirs: Vec<PathBuf> = Vec::new();
    let mut crt_added = false;
    for dir in [
        "/usr/lib/x86_64-linux-gnu",
        "/lib/x86_64-linux-gnu",
        "/usr/lib",
        "/lib",
        "/usr/lib/aarch64-linux-gnu",
        "/lib/aarch64-linux-gnu",
    ] {
        let path = Path::new(dir);
        if !path.is_dir() {
            continue;
        }
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if !seen_dirs.insert(canonical) {
            continue;
        }
        args.push(format!("-L{dir}"));
        search_dirs.push(path.to_path_buf());
        if !crt_added {
            for crt in ["crt1.o", "crti.o", "crtn.o"] {
                let candidate = path.join(crt);
                if candidate.is_file() {
                    args.push(candidate.display().to_string());
                    crt_added = true;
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
    // The runtime archive is a Rust staticlib: its std/panic_unwind
    // objects reference the `_Unwind_*` unwinder API from libgcc_s.
    // Prefer the linker name; many systems ship only the versioned
    // runtime (`libgcc_s.so.1`, no `.so` symlink in the search dirs),
    // in which case link that file directly.
    if search_dirs
        .iter()
        .any(|dir| dir.join("libgcc_s.so").is_file())
    {
        args.push("-lgcc_s".to_string());
    } else if let Some(versioned) = search_dirs
        .iter()
        .map(|dir| dir.join("libgcc_s.so.1"))
        .find(|candidate| candidate.is_file())
    {
        args.push(versioned.display().to_string());
    } else {
        args.push("-lgcc_s".to_string());
    }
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
    for lib in extra_link_libs()? {
        args.push(lib.display().to_string());
    }
    run_command(clang, &args)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn msvc_rejects_a_gnu_runtime_with_instructions() {
        let dir = std::env::temp_dir().join(format!("zyl-msvc-rt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let runtime = dir.join("libzyl_runtime.a");
        std::fs::write(&runtime, b"!<arch>\n").unwrap();
        let error = link_windows_msvc(
            Path::new("lld-link"),
            Path::new("obj.o"),
            &runtime,
            &dir.join("out.exe"),
            false,
            &[],
        )
        .expect_err("a GNU runtime must be refused");
        assert!(error.contains("MSVC toolchain"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
