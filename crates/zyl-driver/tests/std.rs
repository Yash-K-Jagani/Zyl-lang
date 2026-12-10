use std::path::{Path, PathBuf};
use std::process::Command;

fn std_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/std")
}

fn read(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

/// Stdlib fixtures must agree across engines byte-for-byte.
#[test]
fn std_agrees_across_engines() {
    assert_agrees("vec");
    assert_agrees("map");
    assert_agrees("string");
}

fn assert_agrees(name: &str) {
    let program = std_dir().join(format!("{name}.zyl"));
    let expected = read(&std_dir().join(format!("{name}.out")));

    let interp = zyl_driver::run::run_path(&program, zyl_driver::run::Engine::Interp, None)
        .unwrap_or_else(|failure| match failure {
            zyl_driver::run::Failure::Diagnostics(_, diagnostics) => {
                panic!("{name} failed to check: {diagnostics:?}")
            }
            zyl_driver::run::Failure::Internal(message) => panic!("{name}: internal: {message}"),
        });
    assert_eq!(interp.exit_code, 0, "{name} interp exit: {}", interp.stderr);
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
    let exe = std_dir().join(format!("{name}-test.exe"));
    let built = zyl_driver::run::build_path(
        &program,
        zyl_driver::run::EmitMode::Binary,
        Some(exe.clone()),
        false,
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
