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
