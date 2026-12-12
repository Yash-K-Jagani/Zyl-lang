use std::path::{Path, PathBuf};
use std::process::Command;

fn ffi_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/ffi")
}

fn read(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

/// Platform layer: safe wrappers over CRT calls (file write/read, time,
/// env) — native only, like the other foreign-call tests.
#[test]
fn platform_wrappers_native() {
    let program = ffi_dir().join("platform.zyl");
    let expected = b"written 15 hello platform! time-ok env-ok";
    let scratch = ffi_dir().join("platform_roundtrip.txt");
    let _ = std::fs::remove_file(&scratch);

    if !zyl_driver::link::native_link_available() {
        eprintln!("skipping native platform check: no linker path on this host");
        return;
    }
    if zyl_driver::link::find_runtime_archive().is_none() {
        eprintln!("skipping native platform check: runtime archive not built");
        return;
    }
    let exe = ffi_dir().join("platform-test.exe");
    let built = zyl_driver::run::build_path(
        &program,
        zyl_driver::run::EmitMode::Binary,
        Some(exe.clone()),
        false,
        false,
        None,
        None,
        None,
    );
    built.unwrap_or_else(|failure| match failure {
        zyl_driver::run::Failure::Diagnostics(_, diagnostics) => {
            panic!("platform failed to build: {diagnostics:?}")
        }
        zyl_driver::run::Failure::Internal(message) => panic!("platform build: {message}"),
    });
    let output = Command::new(&exe)
        .current_dir(ffi_dir())
        .output()
        .unwrap_or_else(|error| panic!("run platform: {error}"));
    assert_eq!(output.status.code(), Some(0), "platform native exit");
    assert_eq!(output.stdout, expected, "platform native output");
    let _ = std::fs::remove_file(&exe);
    let _ = std::fs::remove_file(&scratch);
}

/// Field offsets must match the C ABI. Native-only: addresses are not
/// observable in the interpreter (asserted).
#[test]
fn layout_probe_matches_c_abi() {
    let program = ffi_dir().join("layout_probe.zyl");
    let expected = b"48matches C ABI";

    let interp = zyl_driver::run::run_path(&program, zyl_driver::run::Engine::Interp, Some(&[]))
        .unwrap_or_else(|_| panic!("layout probe must check in the interpreter"));
    assert_ne!(
        interp.exit_code, 0,
        "the interpreter cannot observe addresses"
    );
    assert!(
        interp.stderr.contains("not available in the interpreter"),
        "unexpected interpreter stderr: {}",
        interp.stderr
    );

    if !zyl_driver::link::native_link_available() {
        eprintln!("skipping native layout check: no linker path on this host");
        return;
    }
    if zyl_driver::link::find_runtime_archive().is_none() {
        eprintln!("skipping native layout check: runtime archive not built");
        return;
    }
    let exe = ffi_dir().join("layout_probe-test.exe");
    let built = zyl_driver::run::build_path(
        &program,
        zyl_driver::run::EmitMode::Binary,
        Some(exe.clone()),
        false,
        false,
        None,
        None,
        None,
    );
    built.unwrap_or_else(|failure| match failure {
        zyl_driver::run::Failure::Diagnostics(_, diagnostics) => {
            panic!("layout_probe failed to build: {diagnostics:?}")
        }
        zyl_driver::run::Failure::Internal(message) => panic!("layout_probe build: {message}"),
    });
    let output = Command::new(&exe)
        .output()
        .unwrap_or_else(|error| panic!("run layout_probe: {error}"));
    assert_eq!(output.status.code(), Some(0), "layout_probe native exit");
    assert_eq!(output.stdout, expected, "layout_probe native output");
    let _ = std::fs::remove_file(&exe);
}

/// Raw-pointer programs must agree across engines byte-for-byte.
#[test]
fn ffi_agree_across_engines() {
    assert_agrees("raw");
    assert_agrees("arena");
}

/// A real C call (`abs`, `puts`) runs on the native engine. The
/// interpreter reports that external functions are unavailable.
#[test]
fn extern_c_calls_native() {
    let program = ffi_dir().join("c_abs.zyl");
    let expected = b"753";

    let interp = zyl_driver::run::run_path(&program, zyl_driver::run::Engine::Interp, Some(&[]))
        .unwrap_or_else(|_| panic!("c_abs must check in the interpreter"));
    assert_ne!(
        interp.exit_code, 0,
        "the interpreter must refuse foreign calls"
    );
    assert!(
        interp.stderr.contains("external function"),
        "unexpected interpreter stderr: {}",
        interp.stderr
    );

    if !zyl_driver::link::native_link_available() {
        eprintln!("skipping native FFI check: no linker path on this host");
        return;
    }
    if zyl_driver::link::find_runtime_archive().is_none() {
        eprintln!("skipping native FFI check: runtime archive not built");
        return;
    }
    let exe = ffi_dir().join("c_abs-test.exe");
    let built = zyl_driver::run::build_path(
        &program,
        zyl_driver::run::EmitMode::Binary,
        Some(exe.clone()),
        false,
        false,
        None,
        None,
        None,
    );
    built.unwrap_or_else(|failure| match failure {
        zyl_driver::run::Failure::Diagnostics(_, diagnostics) => {
            panic!("c_abs failed to build: {diagnostics:?}")
        }
        zyl_driver::run::Failure::Internal(message) => panic!("c_abs build: {message}"),
    });
    let output = Command::new(&exe)
        .output()
        .unwrap_or_else(|error| panic!("run c_abs: {error}"));
    assert_eq!(output.status.code(), Some(0), "c_abs native exit");
    assert_eq!(output.stdout, expected, "c_abs native output");
    let _ = std::fs::remove_file(&exe);
}

fn find_cc() -> Option<String> {
    for name in ["cc", "gcc", "clang"] {
        let exe = if cfg!(windows) {
            format!("{name}.exe")
        } else {
            name.to_string()
        };
        if let Some(path_var) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_var) {
                if dir.join(&exe).is_file() {
                    return Some(exe);
                }
            }
        }
    }
    None
}

/// A project-built shared library links and runs: `mini.c` is compiled
/// to a shared object at test time (never a checked-in binary), linked
/// into `call_mini.zyl` through `ZYL_LINK_LIBS`, and called natively.
#[test]
fn shared_library_calls_native() {
    if !zyl_driver::link::native_link_available() {
        eprintln!("skipping shared-lib check: no linker path on this host");
        return;
    }
    if zyl_driver::link::find_runtime_archive().is_none() {
        eprintln!("skipping shared-lib check: runtime archive not built");
        return;
    }
    let Some(cc) = find_cc() else {
        eprintln!("skipping shared-lib check: no C compiler on PATH");
        return;
    };
    let lib_name = if cfg!(windows) {
        "mini-test.dll"
    } else {
        "libmini-test.so"
    };
    let lib = ffi_dir().join(lib_name);
    // Windows linkers differ: GNU ld accepts the .dll itself, lld-link
    // (MSVC flavor) needs the import library. Ask for an implib
    // explicitly and use whichever import library the compiler made.
    let implib = ffi_dir().join("mini-test.lib");
    let build_shared = |extra: &[String]| {
        let mut cmd = Command::new(&cc);
        cmd.args(["-shared", "-o"])
            .arg(&lib)
            .arg(ffi_dir().join("mini.c"));
        for arg in extra {
            cmd.arg(arg);
        }
        if !cfg!(windows) {
            cmd.arg("-fPIC");
        }
        cmd.output()
            .unwrap_or_else(|error| panic!("run {cc} for shared lib: {error}"))
    };
    let mut built_lib = if cfg!(windows) {
        let with_implib = build_shared(&[format!("-Wl,--out-implib,{}", implib.display())]);
        if with_implib.status.success() {
            with_implib
        } else {
            build_shared(&[])
        }
    } else {
        build_shared(&[])
    };
    assert!(
        built_lib.status.success(),
        "shared lib build failed: {}",
        String::from_utf8_lossy(&built_lib.stderr)
    );
    let link_input = if cfg!(windows) {
        let candidates = [
            implib.clone(),
            ffi_dir().join("libmini-test.a"),
            ffi_dir().join("mini-test.dll.a"),
            lib.clone(),
        ];
        candidates
            .into_iter()
            .find(|candidate| candidate.is_file())
            .unwrap_or_else(|| lib.clone())
    } else {
        lib.clone()
    };

    let program = ffi_dir().join("call_mini.zyl");
    let exe = ffi_dir().join("call_mini-test.exe");
    // SAFETY: restored below before any other test in this process can
    // observe it meaningfully (other links would simply also link the
    // mini library, which is harmless while it exists).
    unsafe { std::env::set_var("ZYL_LINK_LIBS", &link_input) };
    let built = zyl_driver::run::build_path(
        &program,
        zyl_driver::run::EmitMode::Binary,
        Some(exe.clone()),
        false,
        false,
        None,
        None,
        None,
    );
    // SAFETY: see the set_var above.
    unsafe { std::env::remove_var("ZYL_LINK_LIBS") };
    built.unwrap_or_else(|failure| match failure {
        zyl_driver::run::Failure::Diagnostics(_, diagnostics) => {
            panic!("call_mini failed to build: {diagnostics:?}")
        }
        zyl_driver::run::Failure::Internal(message) => panic!("call_mini build: {message}"),
    });
    let output = Command::new(&exe)
        .output()
        .unwrap_or_else(|error| panic!("run {name}: {error}", name = exe.display()));
    assert_eq!(output.status.code(), Some(0), "call_mini native exit");
    assert_eq!(output.stdout, b"425", "call_mini native output");
    let _ = std::fs::remove_file(&exe);
    let _ = std::fs::remove_file(&implib);
    let _ = std::fs::remove_file(ffi_dir().join("libmini-test.a"));
    let _ = std::fs::remove_file(&lib);
}

fn assert_agrees(name: &str) {
    let program = ffi_dir().join(format!("{name}.zyl"));
    let expected = read(&ffi_dir().join(format!("{name}.out")));

    let interp = zyl_driver::run::run_path(&program, zyl_driver::run::Engine::Interp, Some(&[]))
        .unwrap_or_else(|failure| match failure {
            zyl_driver::run::Failure::Diagnostics(_, diagnostics) => {
                panic!("{name} failed to check: {diagnostics:?}")
            }
            zyl_driver::run::Failure::Internal(message) => panic!("{name}: internal: {message}"),
        });
    assert_eq!(interp.exit_code, 0, "{name} interp exit");
    assert_eq!(
        interp.stdout.as_deref().unwrap_or("").as_bytes(),
        expected.as_slice(),
        "{name} interp output"
    );

    if !zyl_driver::link::native_link_available() {
        eprintln!("skipping native check for {name}: no linker path on this host");
        return;
    }
    if zyl_driver::link::find_runtime_archive().is_none() {
        eprintln!("skipping native check for {name}: runtime archive not built");
        return;
    }
    let exe = ffi_dir().join(format!("{name}-test.exe"));
    let built = zyl_driver::run::build_path(
        &program,
        zyl_driver::run::EmitMode::Binary,
        Some(exe.clone()),
        false,
        false,
        None,
        None,
        None,
    );
    let built = built.unwrap_or_else(|failure| match failure {
        zyl_driver::run::Failure::Diagnostics(_, diagnostics) => {
            panic!("{name} failed to build: {diagnostics:?}")
        }
        zyl_driver::run::Failure::Internal(message) => panic!("{name} build: {message}"),
    });
    assert_eq!(built.exit_code, 0, "{name} build exit: {}", built.stderr);

    let output = Command::new(&exe)
        .output()
        .unwrap_or_else(|error| panic!("run {name}: {error}"));
    assert_eq!(output.status.code(), Some(0), "{name} native exit");
    assert_eq!(output.stdout, expected, "{name} native output");
    let _ = std::fs::remove_file(&exe);
}
